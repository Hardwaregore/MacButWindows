//! The preview window: title, content, scrolling, resizing.
#![allow(unsafe_code)]
use super::Content;
use super::info::{self, Facts, Info, Line};
use super::media::{Player, Progress};
use super::pages::{Room, picture_size};
use super::text::{self, Document, Row};
use mbw_core::geom::{Point, Rect};
use mbw_win::gdi::{self, Align, Color, Font, Image, Surface};
use mbw_win::monitors::{self, Monitor};
use mbw_win::{Win, pump, wide};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

#[derive(PartialEq, Debug)]
pub enum ViewEvent { Closed, /** The picture is wanted for the window's new size. */ Again }

/// Moves the bar while something plays.
const TICK: usize = 1;
/// The pointer rests on the info icon.
const HOVER: usize = 2;
const HOVER_MS: u32 = 150;
const NOTCH: i32 = WHEEL_DELTA as i32;

/// It never gets the focus: Explorer keeps it, so the arrow keys go on moving the selection there.
pub struct View {
    pub w: Win,
    near: Win,
    /// The monitor for which the window has the right size. Handle 0: it does not have it yet.
    on: Monitor,
    title: String,
    pub(super) content: Content,
    pub(super) facts: Facts,
    player: Option<Player>,
    /// Text only: the lines broken to `columns`, which is 0 before that is done.
    rows: Vec<Row>,
    columns: usize,
    /// How much of the content lies above the body, in pixels.
    pub(super) offset: i32,
    /// What is left of small wheel movements.
    wheel: i32,
    /// The page behind a picture that needs a certain one.
    behind: Option<Color>,
    dpi: u32,
    dark: bool,
    visible: bool,
    at: Rect,
    /// Where the user has put the window, and how big he made it for contents. Both hold until it is closed.
    centre: Option<Point>,
    size: Option<(i32, i32)>,
    drag: Option<Drag>,
    drawn: Option<Surface>,
    pub(super) info: Info,
    /// The pointer is on the info icon.
    on_info: bool,
    /// Windows will say when the pointer leaves the window.
    tracked: bool,
    /// Where the pointer is on the screen. The tests have one of their own.
    pub(super) pointer: fn() -> Option<Point>,
}
/// `place`: what was at the upper edge when it began. Going back to it after every step keeps small errors from adding up.
#[derive(Clone, Copy)]
enum Drag { Button(Zone), Window { zone: Zone, from: Point, rect: Rect, place: Place }, Scroll, Seek }
/// What is at the upper edge of the body. The parts are those of the page or row that lie above it. A picture is one page.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place { Page(u32, f64), Row { line: usize, from: usize, part: f64 }, Top }

impl View {
    pub fn new() -> windows::core::Result<View> {
        let w = pump::window(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, WS_POPUP | WS_CLIPCHILDREN, "Quick Look")?;
        let nowhere = Monitor { handle: 0, rect: Rect::default(), work: Rect::default(), dpi: 96, primary: false };
        Ok(View {
            w, near: Win::default(), on: nowhere, title: String::new(), content: nothing(), facts: Facts::default(), player: None, rows: vec![], columns: 0, offset: 0, wheel: 0,
            behind: None, dpi: 96, dark: false, visible: false, at: Rect::default(), centre: None, size: None, drag: None, drawn: None, info: Info::new()?, on_info: false, tracked: false, pointer,
        })
    }
    /// The next content belongs to another file, and that begins at its beginning.
    pub(super) fn begin(&mut self, facts: Facts) {
        (self.facts, self.offset, self.wheel) = (facts, 0, 0);
        if let Some(Drag::Window { place, .. }) = &mut self.drag { *place = Place::Top }
    }
    /// Sized for the content on the monitor of `near`, shown without taking the focus. What played before stops.
    /// `near` can be none: then the monitor under the pointer.
    pub fn show(&mut self, near: Win, title: &str, c: Content) -> Option<ViewEvent> {
        self.stop();
        let was_framed = self.content.is_framed();
        (self.rows, self.columns, self.content) = (vec![], 0, c);
        self.behind = if let Content::Picture { image, .. } = &self.content { behind(image) } else { None };
        self.dress(title);
        self.settle(near, was_framed)
    }
    fn dress(&mut self, title: &str) {
        self.title = title.to_owned();
        self.dark = gdi::apps_use_dark();
        gdi::style_panel(self.w, self.dark);
        unsafe { let _ = SetWindowTextW(self.w.h(), PCWSTR(wide(title).as_ptr())); } // for screen readers
    }
    /// Shows the film and its bar. If there is only sound, the content stays and gets a bar.
    pub(super) fn play(&mut self, near: Win, title: &str, p: Player) {
        if p.video().is_some() { self.content = Content::Media }
        self.player = Some(p);
        self.dress(title);
        pump::start_timer(self.w, TICK, 250);
        self.settle(near, true);
    }
    pub(super) fn stop(&mut self) -> Option<Player> {
        pump::stop_timer(self.w, TICK);
        self.player.take()
    }
    pub(super) fn player(&self) -> Option<&Player> { self.player.as_ref() }
    /// Something has changed that only shows in the bar.
    pub(super) fn refresh(&mut self) {
        let Some(p) = self.player.as_ref().map(|p| p.progress()) else { return };
        self.draw_part(|scene, s, at| { scene.draw_bar(s, p, at); at.bar });
    }
    pub fn hide(&mut self) {
        pump::hide(self.w);
        self.stop();
        pump::stop_timer(self.w, HOVER);
        self.info.hide();
        (self.visible, self.centre, self.size, self.drag, self.on_info, self.tracked) = (false, None, None, None, false, false);
        (self.content, self.facts, self.rows, self.columns, self.drawn) = (nothing(), Facts::default(), vec![], 0, None);
    }
    /// The most that a picture or a page can use.
    pub(super) fn room(&self, near: Win) -> Room {
        let m = self.monitor(near);
        let Some((w, h)) = self.size else { return room(m.work, m.dpi, false) };
        let b = parts((w.min(m.work.width()), h.min(m.work.height())), m.dpi, false, true).body;
        Room { w: b.width(), h: b.height(), dpi: m.dpi, fixed: true }
    }

    /// The window stays on its monitor until it is closed or `near` is another window.
    fn monitor(&self, near: Win) -> Monitor {
        if self.centre.is_some() || self.visible && near == self.near { monitors::of_window(self.w) } else if near.is_none() { monitors::under_pointer() } else { monitors::of_window(near) }
    }
    /// Gives the window the size and place its content needs, and shows it. `was_framed`: until now it has shown contents, not a card.
    fn settle(&mut self, near: Win, was_framed: bool) -> Option<ViewEvent> {
        let m = self.monitor(near);
        self.near = near;
        self.arrange(m, was_framed && self.visible);
        self.visible = true;
        pump::show_on_top(self.w, self.at);
        self.present();
        self.look_for_pointer();
        self.ask()
    }
    /// `keep`: the present size does for something whose own size is not known.
    fn arrange(&mut self, m: Monitor, keep: bool) {
        let place = self.place();
        // While the mouse holds the window, it keeps its size and place.
        let (is_new, held) = (m.handle != self.on.handle, self.drag.is_some());
        self.on = if held { Monitor { handle: 0, ..m } } else { m };
        if !held {
            self.rescale(m.dpi);
            let framed = self.content.is_framed();
            let unknown = matches!(self.content, Content::Loading | Content::Picture { full: (0, 0), .. });
            let (w, h) = match self.size {
                _ if unknown && keep => (self.at.width(), self.at.height()),
                Some(size) if framed => size,
                _ => {
                    let (body, more) = (self.wanted(m), around(m.dpi, self.player.is_some(), framed));
                    (body.0.max(px(MIN.0, m.dpi)) + more.0, body.1.max(px(MIN.1, m.dpi)) + more.1)
                }
            };
            let centre = self.centre.unwrap_or(Point { x: (m.work.left + m.work.right) / 2, y: (m.work.top + m.work.bottom) / 2 });
            let r = placed((w.min(m.work.width()), h.min(m.work.height())), centre, m.work);
            // Two pictures may differ by a pixel or two. The window should not twitch.
            let same = !is_new && (r.width() - self.at.width()).abs() <= 4 && (r.height() - self.at.height()).abs() <= 4;
            if !(self.visible && same) { self.at = r }
        }
        self.lay_out(place);
        self.render();
    }
    /// The size of the body that shows the content best on this monitor.
    fn wanted(&mut self, m: Monitor) -> (i32, i32) {
        let (px, room) = (|n| px(n, m.dpi), room(m.work, m.dpi, self.player.is_some()));
        match &mut self.content {
            Content::Picture { image, full, drawing } => { let (w, h) = picture_size(if *full == (0, 0) { (image.w, image.h) } else { *full }, *drawing, room); (w as i32, (h as i32).min(room.h)) }
            Content::Pdf(p) => { let paper = p.paper(room); p.layout(paper, px(GAP)); (paper, p.height().min(room.h)) }
            Content::Text(d) => {
                let w = ((text::columns(&d.lines) as f32 * letter_width(m.dpi)) as i32 + 2 * px(PAD.0) + 1).min(room.w);
                self.wrap(columns(w, m.dpi));
                (w, self.scene().height(Rect::default()).max(px(LEAST_TEXT)).min(room.h))
            }
            Content::Media => { let (w, h) = self.player.as_ref().and_then(|p| p.video()).unwrap_or((640, 360)); fit((px(w.min(20_000) as i32), px(h.min(20_000) as i32)), (room.w, room.h)) }
            Content::Card { .. } | Content::Loading => (px(CARD.0), px(CARD.1)),
        }
    }
    /// What the content may fill now. While the mouse holds the window, that is what there is.
    fn limits(&self) -> Room {
        if self.size.is_none() && self.drag.is_none() { return room(self.on.work, self.dpi, false) }
        let b = self.parts().body;
        Room { w: b.width(), h: b.height(), dpi: self.dpi, fixed: self.size.is_some() }
    }
    fn wrap(&mut self, columns: usize) {
        let Content::Text(d) = &self.content else { return };
        if columns != self.columns { (self.rows, self.columns) = (text::wrap(&d.lines, columns), columns) }
    }
    fn place(&self) -> Place {
        if let Some(Drag::Window { place, .. }) = self.drag { return place }
        match &self.content {
            Content::Pdf(p) => { let (page, part) = p.place(self.offset); Place::Page(page, part) }
            Content::Text(_) => {
                let (above, line) = (self.offset - px(PAD.1, self.dpi), px(LINE, self.dpi));
                let row = ((above.max(0) / line) as usize).min(self.rows.len().saturating_sub(1));
                self.rows.get(row).map_or(Place::Top, |r| Place::Row { line: r.line, from: r.from, part: (above - row as i32 * line) as f64 / line as f64 })
            }
            Content::Picture { .. } => Place::Page(0, self.offset as f64 / self.height().max(1) as f64),
            _ => Place::Top,
        }
    }
    /// Breaks the text or lays the pages for the present size, and goes back to `place`.
    fn lay_out(&mut self, place: Place) {
        let (body, limits, dpi) = (self.parts().body, self.limits(), self.dpi);
        self.wrap(columns(body.width(), dpi));
        if let Content::Pdf(p) = &mut self.content { p.layout(p.paper(limits).min(body.width()), px(GAP, dpi)) }
        let offset = match (&self.content, place) {
            (Content::Pdf(p), Place::Page(page, part)) => p.offset_of((page, part)),
            (Content::Picture { .. }, Place::Page(_, part)) => (part * self.height() as f64).round() as i32,
            (Content::Text(_), Place::Row { line, from, part }) => px(PAD.1, dpi) + ((text::find(&self.rows, line, from) as f64 + part) * px(LINE, dpi) as f64).round() as i32,
            _ => 0,
        };
        self.offset = offset.clamp(0, self.last());
    }
    fn scene(&self) -> Scene<'_> {
        Scene {
            title: &self.title, content: &self.content, rows: &self.rows, offset: self.offset, behind: self.behind, limits: self.limits(), progress: self.player.as_ref().map(|p| p.progress()),
            dpi: self.dpi, dark: self.dark, on_info: self.on_info, rough: self.is_stretched(),
        }
    }
    fn parts(&self) -> Parts { parts((self.at.width(), self.at.height()), self.dpi, self.player.is_some(), self.content.is_framed()) }
    fn redraw(&mut self) { self.render(); self.present() }
    fn render(&mut self) {
        if let (Content::Media, Some(p)) = (&self.content, &self.player) { p.place(self.parts().body) }
        let old = self.drawn.take();
        self.drawn = self.scene().draw((self.at.width(), self.at.height()), old);
    }
    fn present(&self) { if let Some(s) = &self.drawn { let (w, h) = s.size(); s.present(self.w, Rect { left: 0, top: 0, right: w, bottom: h }, Point::default()) } }
    /// Draws one part again. `draw` says which.
    fn draw_part(&mut self, draw: impl Fn(&Scene, &mut Surface, &Parts) -> Rect) {
        let Some(mut s) = self.drawn.take() else { return };
        let r = draw(&self.scene(), &mut s, &self.parts());
        s.present(self.w, r, Point { x: r.left, y: r.top });
        self.drawn = Some(s);
    }

    /// Has the decoder make what is missing or was made for another size.
    fn ask(&mut self) -> Option<ViewEvent> {
        if self.is_stretched() { return None }
        let (h, limits) = (self.parts().body.height(), self.limits());
        match &mut self.content {
            Content::Pdf(p) => p.request(self.offset, h),
            Content::Picture { image, full, drawing } if self.drag.is_none() && *full != (0, 0) && picture_size(*full, *drawing, limits) != (image.w, image.h) => return Some(ViewEvent::Again),
            _ => {}
        }
        None
    }
    /// None: it cannot be drawn. It may come long after the document, so nothing else changes.
    pub(super) fn page_drawn(&mut self, page: u32, image: Option<Image>) {
        let (offset, h) = (self.offset, self.parts().body.height());
        let Content::Pdf(p) = &mut self.content else { return };
        p.put(page, image, offset, h);
        if p.visible(offset, h).contains(&page) { self.redraw() }
        self.ask();
    }

    fn height(&self) -> i32 { self.scene().height(self.parts().body) }
    fn last(&self) -> i32 { self.scene().last(self.parts().body) }
    fn scroll_to(&mut self, offset: i32) {
        let offset = offset.clamp(0, self.last());
        if offset == self.offset { return }
        self.offset = offset;
        self.redraw();
        self.refresh_info();
        self.ask();
    }
    /// Small steps of a touchpad count at once, and what is less than a pixel adds up.
    fn wheel(&mut self, delta: i32) {
        self.wheel += delta * px(STEP, self.dpi);
        let n = self.wheel / NOTCH;
        self.wheel -= n * NOTCH;
        self.scroll_to(self.offset - n);
    }

    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> (Option<isize>, Option<ViewEvent>) {
        if w != self.w { return (None, None) }
        let p = Point { x: lp as i16 as i32, y: (lp >> 16) as i16 as i32 };
        const CONTROL: usize = 8;
        let event = match msg {
            WM_PAINT => { self.present(); return (None, None) }
            WM_ERASEBKGND => return (Some(1), None),
            WM_MOUSEACTIVATE => return (Some(MA_NOACTIVATE as isize), None),
            WM_SETCURSOR => { self.show_cursor(); return (Some(1), None) }
            WM_CLOSE => Some(ViewEvent::Closed), // the window itself is used again
            WM_TIMER if wp == TICK => { if self.player.as_ref().is_some_and(|p| !p.progress().paused) { self.refresh() } None }
            WM_TIMER if wp == HOVER => { self.rested(); None }
            // With Control it means "bigger", also when two fingers are spread. That we do not have.
            WM_MOUSEWHEEL => { if wp & CONTROL == 0 && !matches!(self.drag, Some(Drag::Window { .. })) { self.wheel((wp >> 16) as i16 as i32) } None }
            WM_LBUTTONDOWN => { self.press(p); None }
            WM_MOUSEMOVE => { if matches!(self.drag, None | Some(Drag::Button(_))) { self.hover(p) } else { self.pull(p) } None }
            WM_MOUSELEAVE => { self.tracked = false; self.pointed(false); None }
            WM_LBUTTONUP => self.release(p),
            WM_CAPTURECHANGED => { let drag = self.drag.take(); drag.and_then(|d| self.let_go(d)) }
            WM_DPICHANGED | WM_DISPLAYCHANGE if self.visible && self.drag.is_none() => self.settle(self.near, true),
            WM_SETTINGCHANGE if self.visible && gdi::apps_use_dark() != self.dark => { let title = std::mem::take(&mut self.title); self.dress(&title); self.redraw(); self.refresh_info(); None }
            _ => return (None, None),
        };
        (Some(0), event)
    }
    fn zone(&self, p: Point) -> Zone { self.scene().zone(&self.parts(), (self.at.width(), self.at.height()), p) }
    fn zone_under_pointer(&self) -> Option<Zone> { (self.pointer)().map(|p| self.zone(Point { x: p.x - self.at.left, y: p.y - self.at.top })) }
    fn show_cursor(&self) {
        let shape = match self.zone_under_pointer() {
            None => return,
            Some(Zone::Edge(_, 0)) => IDC_SIZEWE,
            Some(Zone::Edge(0, _)) => IDC_SIZENS,
            Some(Zone::Edge(x, y)) => if x == y { IDC_SIZENWSE } else { IDC_SIZENESW },
            _ => IDC_ARROW,
        };
        unsafe { if let Ok(c) = LoadCursorW(None, shape) { SetCursor(Some(c)); } }
    }

    // The info icon and its panel.

    fn hover(&mut self, p: Point) {
        if !self.tracked {
            let mut leave = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.w.h(), dwHoverTime: 0 };
            self.tracked = unsafe { TrackMouseEvent(&mut leave) }.is_ok();
        }
        self.pointed(self.zone(p) == Zone::Info);
    }
    fn pointed(&mut self, on_info: bool) {
        if on_info == self.on_info { return }
        self.on_info = on_info;
        self.draw_part(|scene, s, at| { scene.draw_title(s, at); at.head });
        if on_info { return pump::start_timer(self.w, HOVER, HOVER_MS) }
        pump::stop_timer(self.w, HOVER);
        self.info.hide();
    }
    /// The timer may have run out just before the pointer left or the window was closed, and its message comes all the same.
    fn rested(&mut self) {
        pump::stop_timer(self.w, HOVER);
        if self.visible && self.on_info && self.zone_under_pointer() == Some(Zone::Info) { self.show_info() }
    }
    fn show_info(&mut self) {
        let (at, icon) = (self.at, self.parts().info);
        let icon = Rect { left: at.left + icon.left, top: at.top + icon.top, right: at.left + icon.right, bottom: at.top + icon.bottom };
        self.info.show(&self.facts.name, &info::lines(&self.facts, self.own_lines()), icon, monitors::of_window(self.w).work, self.dpi, self.dark);
    }
    /// After a change of what the panel says.
    pub(super) fn refresh_info(&mut self) { if self.info.visible { self.show_info() } }
    /// The window has changed under a pointer that may stand still. An open panel moves with the icon, and comes above the preview again.
    fn look_for_pointer(&mut self) {
        if self.zone_under_pointer() != Some(Zone::Info) { self.pointed(false) }
        self.refresh_info();
    }
    /// What only this kind of content can tell.
    fn own_lines(&self) -> Vec<Line> {
        let dimensions = |(w, h): (u32, u32)| ("Dimensions", format!("{w} \u{D7} {h}"));
        match &self.content {
            Content::Picture { full, .. } if *full != (0, 0) => vec![dimensions(*full)],
            Content::Pdf(p) => vec![("Page", format!("{} of {}", p.current(self.offset, self.parts().body.height()) + 1, p.count()))],
            Content::Text(d) => vec![("Lines", if d.cut { "First 2 MB".into() } else { d.lines.len().to_string() })],
            Content::Media => {
                let length = self.player.as_ref().map(|p| p.progress().length).filter(|l| *l > 0.0).map(|l| ("Length", clock(l)));
                self.player.as_ref().and_then(|p| p.video()).map(dimensions).into_iter().chain(length).collect()
            }
            _ => vec![],
        }
    }

    // The mouse. Moving and resizing is done here: Windows' own way is made for windows that can be activated.

    fn on_screen(&self, p: Point) -> Point { Point { x: p.x + self.at.left, y: p.y + self.at.top } }
    /// While an edge is dragged. Then speed counts more than beauty.
    fn is_stretched(&self) -> bool { matches!(self.drag, Some(Drag::Window { zone: Zone::Edge(..), .. })) }
    fn press(&mut self, p: Point) {
        let zone = self.zone(p);
        if zone != Zone::Info { self.pointed(false) }
        self.drag = Some(match zone {
            Zone::Title | Zone::Edge(..) => Drag::Window { zone, from: self.on_screen(p), rect: self.at, place: self.place() },
            Zone::ScrollBar => Drag::Scroll,
            Zone::Track => Drag::Seek,
            _ => Drag::Button(zone),
        });
        unsafe { SetCapture(self.w.h()); }
        if matches!(zone, Zone::ScrollBar | Zone::Track) { self.pull(p) }
    }
    fn pull(&mut self, p: Point) {
        match self.drag {
            Some(Drag::Window { zone, from, rect, place }) => {
                let now = self.on_screen(p);
                let edge = if let Zone::Edge(x, y) = zone { (x, y) } else { (0, 0) };
                let more = around(self.dpi, self.player.is_some(), self.content.is_framed());
                let to = dragged(rect, edge, (now.x - from.x, now.y - from.y), (px(MIN.0, self.dpi) + more.0, px(MIN.1, self.dpi) + more.1));
                self.move_to(to, zone, place);
                self.follow_dpi(zone, now, place);
            }
            // The thumb's middle follows the pointer.
            Some(Drag::Scroll) => {
                let body = self.parts().body;
                let Some((_, length)) = self.scene().thumb(body) else { return };
                let way = (body.height() - length).max(1) as i64;
                self.scroll_to(((p.y - body.top - length / 2) as i64 * self.last() as i64 / way).clamp(0, i32::MAX as i64) as i32);
            }
            Some(Drag::Seek) => if let Some(player) = &self.player {
                let track = self.parts().track;
                player.seek((p.x - track.left) as f64 / track.width().max(1) as f64);
                self.refresh();
            },
            Some(Drag::Button(_)) | None => {}
        }
    }
    fn release(&mut self, p: Point) -> Option<ViewEvent> {
        let drag = self.drag.take();
        unsafe { let _ = ReleaseCapture(); }
        let drag = drag?;
        if let Drag::Button(zone) = drag && zone == self.zone(p) {
            if zone == Zone::Close { return Some(ViewEvent::Closed) }
            if zone == Zone::Play && let Some(p) = &self.player { p.toggle(); self.refresh() }
        }
        self.let_go(drag)
    }
    /// The mouse no longer holds the window.
    fn let_go(&mut self, drag: Drag) -> Option<ViewEvent> {
        // New content came meanwhile, or this is another monitor. On the same one nothing is corrected: the user may want the window half outside.
        let m = monitors::of_window(self.w);
        if (m.handle, m.dpi) != (self.on.handle, self.dpi) { return self.settle(self.near, true) }
        // Smooth again, until something sharper comes.
        if matches!(drag, Drag::Window { zone: Zone::Edge(..), .. }) { self.redraw() }
        self.look_for_pointer();
        self.ask()
    }
    fn move_to(&mut self, r: Rect, zone: Zone, place: Place) {
        if r == self.at { return }
        let resized = (r.width(), r.height()) != (self.at.width(), self.at.height());
        self.at = r;
        self.centre = Some(Point { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 });
        if resized {
            if let Zone::Edge(..) = zone && self.content.is_framed() { self.size = Some((r.width(), r.height())) }
            self.lay_out(place);
            self.render();
        }
        pump::show_on_top(self.w, r);
        if resized { self.present() }
    }
    /// On a monitor with another scale everything gets its size. The pointer stays over the same spot.
    fn follow_dpi(&mut self, zone: Zone, pointer: Point, place: Place) {
        let Some(m) = monitors::all().into_iter().find(|m| m.rect.contains(pointer)) else { return };
        if m.dpi == self.dpi { return }
        let scaled = |n| scaled(n, self.dpi, m.dpi);
        let (left, top) = (pointer.x - scaled(pointer.x - self.at.left), pointer.y - scaled(pointer.y - self.at.top));
        let r = Rect { left, top, right: left + scaled(self.at.width()), bottom: top + scaled(self.at.height()) };
        self.rescale(m.dpi);
        self.drag = Some(Drag::Window { zone, from: pointer, rect: r, place });
        self.move_to(r, zone, place);
    }
    /// A size that was set by hand goes along.
    fn rescale(&mut self, dpi: u32) {
        self.size = self.size.map(|(w, h)| (scaled(w, self.dpi, dpi), scaled(h, self.dpi, dpi)));
        self.dpi = dpi;
    }
}
impl Drop for View { fn drop(&mut self) { self.player = None; pump::destroy(self.w) } }

fn nothing() -> Content { Content::Card { icon: None, lines: vec![] } }
fn pointer() -> Option<Point> {
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok().map(|()| Point { x: p.x, y: p.y })
}

// ---- Sizes and places. Those in capitals are meant for 100 % ----

const TITLE: i32 = 36;
const BAR: i32 = 44;
/// Left and right of contents and below them.
const MARGIN: i32 = 6;
/// Between two pages.
pub(super) const GAP: i32 = 10;
/// The smallest body.
const MIN: (i32, i32) = (360, 160);
const CARD: (i32, i32) = (560, 208);
/// One notch of the wheel.
const STEP: i32 = 100;
/// The least height for a text.
const LEAST_TEXT: i32 = 420;
/// Beside a text, and above and below it.
const PAD: (i32, i32) = (24, 18);
const LINE: i32 = 22;

pub(super) fn px(n: i32, dpi: u32) -> i32 { (n * dpi as i32 + 48) / 96 }
/// From one scale to another. Rounded, so that there and back is the same size again.
fn scaled(n: i32, from: u32, to: u32) -> i32 { (n as f64 * to as f64 / from.max(1) as f64).round() as i32 }
/// How much bigger the window is than its body.
fn around(dpi: u32, bar: bool, framed: bool) -> (i32, i32) {
    let margin = if framed { px(MARGIN, dpi) } else { 0 };
    (2 * margin, px(TITLE, dpi) + margin + if bar { px(BAR, dpi) } else { 0 })
}
/// The biggest body for contents. It leaves some of the screen free.
fn room(work: Rect, dpi: u32, bar: bool) -> Room {
    let (w, h) = around(dpi, bar, true);
    Room { w: (work.width() * 90 / 100 - w).max(1), h: (work.height() * 94 / 100 - h).max(1), dpi, fixed: false }
}
/// Around `centre`, but inside the screen.
fn placed((w, h): (i32, i32), centre: Point, work: Rect) -> Rect {
    let (left, top) = ((centre.x - w / 2).min(work.right - w).max(work.left), (centre.y - h / 2).min(work.bottom - h).max(work.top));
    Rect { left, top, right: left + w, bottom: top + h }
}
/// `edge` (0, 0) moves the whole window; -1 is the left or upper edge, 1 the right or lower one.
fn dragged(r: Rect, edge: (i32, i32), by: (i32, i32), least: (i32, i32)) -> Rect {
    let side = |from: i32, to: i32, edge: i32, by: i32, least: i32| match edge { -1 => ((from + by).min(to - least), to), 1 => (from, (to + by).max(from + least)), _ => (from, to) };
    if edge == (0, 0) { return Rect { left: r.left + by.0, top: r.top + by.1, right: r.right + by.0, bottom: r.bottom + by.1 } }
    let ((left, right), (top, bottom)) = (side(r.left, r.right, edge.0, by.0, least.0), side(r.top, r.bottom, edge.1, by.1, least.1));
    Rect { left, top, right, bottom }
}
/// As big as possible inside `room`, but not bigger than it is.
fn fit((w, h): (i32, i32), room: (i32, i32)) -> (i32, i32) {
    let k = (room.0 as f64 / w.max(1) as f64).min(room.1 as f64 / h.max(1) as f64).min(1.0);
    (((w as f64 * k).round() as i32).max(1), ((h as f64 * k).round() as i32).max(1))
}
fn centred((w, h): (i32, i32), r: Rect) -> Rect { let (left, top) = (r.left + (r.width() - w) / 2, r.top + (r.height() - h) / 2); Rect { left, top, right: left + w, bottom: top + h } }

fn text_font(dpi: u32) -> Font { Font::new("Cascadia Mono", px(15, dpi), 400) }
fn letter_width(dpi: u32) -> f32 {
    const N: usize = 40; // the width of one is not a whole number
    let wide = Rect { left: 0, top: 0, right: 10_000, bottom: 10 };
    let w = Surface::new(1, 1).map_or(0, |mut s| s.text(wide, &"0".repeat(N), &text_font(dpi), Color(0), Align::Left));
    (w as f32 / N as f32).max(1.0)
}
fn columns(body: i32, dpi: u32) -> usize { ((body - 2 * px(PAD.0, dpi)) as f32 / letter_width(dpi)).max(1.0) as usize }

/// Rectangles inside the window. `head` is the whole upper strip, `title` what the name may fill.
struct Parts { head: Rect, close: Rect, title: Rect, info: Rect, body: Rect, scroll: Rect, bar: Rect, play: Rect, track: Rect, time: Rect }
fn parts((w, h): (i32, i32), dpi: u32, bar: bool, framed: bool) -> Parts {
    let p = |n| px(n, dpi);
    let margin = if framed { p(MARGIN) } else { 0 };
    let (title, foot) = (p(TITLE), h - margin - if bar { p(BAR) } else { 0 });
    let head = |left, right| Rect { left, top: 0, right, bottom: title };
    // With the margin, or the buttons would stand too high.
    let low = |left, right| Rect { left, top: foot, right, bottom: h };
    let beside = p(if framed { 44 } else { 40 });
    let body = Rect { left: margin, top: title, right: w - margin, bottom: foot };
    Parts {
        head: head(0, w), close: head(p(4), p(40)), title: head(beside, w - beside), info: Rect { left: w - p(38), top: p(2), right: w - p(6), bottom: p(34) },
        scroll: Rect { left: body.right - p(14), ..body }, body, bar: low(0, w), play: low(p(4), p(44)), track: Rect { top: foot + p(10), bottom: h - p(10), ..low(p(48), w - p(120)) }, time: low(w - p(110), w - p(6)),
    }
}

/// What the pointer is over. `Edge`: see `dragged`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone { Edge(i32, i32), Close, Info, Title, Play, Track, ScrollBar, Body }

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// ---- The picture of the window ----

/// `rough`: it will be drawn again in a moment, so it must be fast.
struct Scene<'a> { title: &'a str, content: &'a Content, rows: &'a [Row], offset: i32, behind: Option<Color>, limits: Room, progress: Option<Progress>, dpi: u32, dark: bool, on_info: bool, rough: bool }
const WHITE: Color = Color(0xFFFF_FFFF);
const BLACK: Color = Color(0xFF1E_1E1E);
/// The page on which less of a picture with clear parts gets lost: it can be black writing or white writing, on a light and on a dark desktop. None: it has hardly any clear parts.
fn behind(i: &Image) -> Option<Color> {
    let (mut all, mut clear, mut dark, mut light) = (0, 0, 0, 0);
    // Every seventh pixel says enough.
    for px in i.bgra.as_chunks::<4>().0.iter().step_by(7) {
        let [b, g, r, a] = px.map(u32::from);
        all += 1;
        if a < 128 { clear += 1 }
        if a < 32 { continue }
        // How bright it is for the eye, from 0 to 255. The colours already contain their alpha.
        match (2 * r + 5 * g + b) * 32 / a { 0..90 => dark += 1, 180.. => light += 1, _ => {} }
    }
    (clear * 20 > all).then_some(if light > dark { BLACK } else { WHITE })
}
impl Scene<'_> {
    fn px(&self, n: i32) -> i32 { px(n, self.dpi) }
    /// Of the whole content, 0 if it always fits.
    fn height(&self, body: Rect) -> i32 {
        match self.content {
            Content::Pdf(p) => p.height(),
            Content::Text(_) => self.rows.len() as i32 * self.px(LINE) + 2 * self.px(PAD.1),
            Content::Picture { image, full, drawing } => self.picture(image, *full, *drawing, body).1,
            _ => 0,
        }
    }
    /// The size in which it is shown. A thumbnail fills the body.
    fn picture(&self, image: &Image, full: (u32, u32), drawing: bool, body: Rect) -> (i32, i32) {
        let body = Room { w: body.width(), h: body.height(), dpi: self.dpi, fixed: true };
        let (w, h) = if full == (0, 0) { picture_size((image.w, image.h), false, body) } else { picture_size(full, drawing, self.limits) };
        (w as i32, h as i32)
    }
    /// The furthest that one can scroll. Some pages are a pixel too tall, because sizes are rounded.
    fn last(&self, body: Rect) -> i32 { let more = self.height(body) - body.height(); if more > 4 { more } else { 0 } }
    /// Top and length of the scroll bar's thumb inside the body. None: there is nothing to scroll.
    fn thumb(&self, body: Rect) -> Option<(i32, i32)> {
        let (last, shown) = (self.last(body) as i64, body.height() as i64);
        if last == 0 { return None }
        let length = (shown * shown / self.height(body) as i64).max(self.px(24) as i64).min(shown);
        Some((((shown - length) * self.offset as i64 / last) as i32, length as i32))
    }

    fn zone(&self, at: &Parts, (w, h): (i32, i32), p: Point) -> Zone {
        let near = |p: i32, size: i32, reach: i32| if p < reach { -1 } else if p >= size - reach { 1 } else { 0 };
        let framed = self.content.is_framed();
        let (edge, corner) = (self.px(if framed { MARGIN } else { 5 }), self.px(14));
        let (x, y) = (near(p.x, w, edge), near(p.y, h, edge));
        // Close to a corner both sides count.
        if y != 0 { return Zone::Edge(near(p.x, w, corner), y) }
        if x != 0 { return Zone::Edge(x, near(p.y, h, corner)) }
        let playing = self.progress.is_some();
        match () {
            _ if at.close.contains(p) => Zone::Close,
            _ if framed && at.info.contains(p) => Zone::Info,
            _ if p.y < at.body.top => Zone::Title,
            _ if playing && at.play.contains(p) => Zone::Play,
            _ if playing && at.track.contains(p) => Zone::Track,
            // A click on the film, as on the button.
            _ if at.body.contains(p) && matches!(self.content, Content::Media) => Zone::Play,
            _ if at.scroll.contains(p) && self.last(at.body) > 0 => Zone::ScrollBar,
            _ => Zone::Body,
        }
    }

    /// Frame, page, writing, less important writing, lines.
    fn colours(&self) -> [Color; 5] {
        if self.dark { [0xFF2B_2B2B, BLACK.0, 0xFFFF_FFFF, 0xB3FF_FFFF, 0x40FF_FFFF] } else { [0xFFF3_F3F3, WHITE.0, 0xE600_0000, 0x9900_0000, 0x3300_0000] }.map(Color)
    }
    /// `old` is used again if it has this size. That saves some milliseconds.
    fn draw(&self, size: (i32, i32), old: Option<Surface>) -> Option<Surface> {
        let at = parts(size, self.dpi, self.progress.is_some(), self.content.is_framed());
        let [frame, page, ink, soft, _] = self.colours();
        let mut s = old.filter(|s| s.size() == size).or_else(|| Surface::new(size.0, size.1))?;
        s.fill(at.body, match self.content { Content::Pdf(_) => frame, Content::Media => Color(0xFF00_0000), Content::Picture { .. } => self.behind.unwrap_or(page), _ => page });
        match self.content {
            Content::Picture { image, full, drawing } => {
                let (w, h) = self.picture(image, *full, *drawing, at.body);
                let top = at.body.top - self.offset;
                self.image(&mut s, image, if self.last(at.body) > 0 { Rect { top, bottom: top + h, ..centred((w, h), at.body) } } else { centred((w, h), at.body) });
            }
            Content::Pdf(_) => self.draw_pages(&mut s, at.body),
            Content::Text(d) => self.draw_text(&mut s, d, at.body, ink),
            Content::Loading => { s.text(at.body, "Loading\u{2026}", &self.writing(), soft, Align::Centre); }
            Content::Media => {}
            Content::Card { icon, lines } => self.draw_card(&mut s, icon.as_ref(), lines, at.body, ink, soft),
        }
        self.draw_thumb(&mut s, &at);
        // What stands out of the body is cut off here.
        let b = at.body;
        for r in [Rect { left: 0, right: b.left, ..b }, Rect { left: b.right, right: size.0, ..b }, Rect { left: 0, top: b.bottom, right: size.0, bottom: size.1 }] { s.fill(r, frame) }
        // A film is a window of its own, with square corners.
        if self.content.is_framed() && !matches!(self.content, Content::Media) { s.round_off(b, self.px(4), frame) }
        self.draw_title(&mut s, &at);
        if let Some(p) = self.progress { self.draw_bar(&mut s, p, &at) }
        Some(s)
    }
    fn writing(&self) -> Font { Font::new("Segoe UI", self.px(13), 400) }
    fn image(&self, s: &mut Surface, i: &Image, to: Rect) { if self.rough { s.image_rough(i, to) } else { s.image(i, to) } }
    /// Also over an older one.
    fn draw_title(&self, s: &mut Surface, at: &Parts) {
        let ([frame, _, ink, soft, _], framed) = (self.colours(), self.content.is_framed());
        let icons = |n| Font::new("Segoe Fluent Icons", self.px(n), 400);
        s.fill(at.head, frame);
        s.text(at.close, "\u{E8BB}", &icons(11), ink, Align::Centre);
        s.text(at.title, self.title, &Font::new("Segoe UI", self.px(13), 600), ink, if framed { Align::Left } else { Align::Centre });
        if !framed { return }
        if self.on_info { s.round_rect(at.info, self.px(4), Color(if self.dark { 0x1AFF_FFFF } else { 0x1400_0000 })) }
        s.text(at.info, "\u{E946}", &icons(16), if self.on_info { ink } else { soft }, Align::Centre);
    }
    fn draw_pages(&self, s: &mut Surface, body: Rect) {
        let Content::Pdf(p) = self.content else { return };
        // A document that is shorter than the window stands in the middle.
        let start = body.top + ((body.height() - p.height()) / 2).max(0) - self.offset;
        for page in p.visible(self.offset, body.height()) {
            let (top, w, h) = p.spot(page);
            let left = body.left + (body.width() - w) / 2;
            let r = Rect { left, top: start + top, right: left + w, bottom: start + top + h };
            if let Some(Some(i)) = p.image(page) { self.image(s, i, r); continue }
            // Not drawn yet, or never.
            s.fill(r, WHITE);
            if p.image(page).is_some() && let Some(seen) = r.intersect(&body) { s.text(seen, "This page cannot be shown.", &self.writing(), Color(0x9900_0000), Align::Centre); }
        }
    }
    fn draw_text(&self, s: &mut Surface, d: &Document, body: Rect, ink: Color) {
        let (font, line) = (text_font(self.dpi), self.px(LINE));
        let first = ((self.offset - self.px(PAD.1)).max(0) / line) as usize;
        let start = body.top + self.px(PAD.1) - self.offset + first as i32 * line;
        for (y, row) in (start..body.bottom).step_by(line as usize).zip(self.rows.iter().skip(first)) {
            let r = Rect { left: body.left + self.px(PAD.0), top: y, right: body.right - self.px(14), bottom: y + line };
            if let Some(part) = d.lines.get(row.line).and_then(|l| l.get(row.from..row.to)) { s.text(r, part, &font, ink, Align::Left); }
        }
    }
    fn draw_thumb(&self, s: &mut Surface, at: &Parts) {
        let Some((top, length)) = self.thumb(at.body) else { return };
        let top = at.body.top + top;
        let thumb = Rect { left: at.scroll.left + self.px(5), top: top + self.px(2), right: at.scroll.right - self.px(4), bottom: top + length - self.px(2) };
        // Paper is always white, beside it can be the dark frame, and a picture has any colour.
        let colour = if matches!(self.content, Content::Text(_)) { self.colours()[4] } else { Color(0x8080_8080) };
        s.round_rect(thumb, thumb.width() / 2, colour);
    }
    fn draw_card(&self, s: &mut Surface, icon: Option<&Image>, lines: &[String], body: Rect, ink: Color, soft: Color) {
        let (pad, side) = (self.px(24), self.px(160));
        let middle = (body.top + body.bottom) / 2;
        let left = if icon.is_some() { 2 * pad + side } else { pad };
        if let Some(i) = icon {
            let frame = Rect { left: pad, top: middle - side / 2, right: pad + side, bottom: middle + side / 2 };
            s.image(i, centred(fit((i.w as i32, i.h as i32), (side, side)), frame));
        }
        let (name, small) = (Font::new("Segoe UI", self.px(18), 600), self.writing());
        let (first, other) = (self.px(32), self.px(22));
        let mut y = middle - (first + other * (lines.len() as i32 - 1).max(0)) / 2;
        for (i, l) in lines.iter().enumerate() {
            let (height, font, colour) = if i == 0 { (first, &name, ink) } else { (other, &small, soft) };
            s.text(Rect { left, top: y, right: body.right - pad, bottom: y + height }, l, font, colour, Align::Left);
            y += height;
        }
    }
    /// Also over an older one.
    fn draw_bar(&self, s: &mut Surface, p: Progress, at: &Parts) {
        let [frame, _, ink, _, faint] = self.colours();
        s.fill(at.bar, frame);
        s.text(at.play, if p.paused { "\u{E768}" } else { "\u{E769}" }, &Font::new("Segoe Fluent Icons", self.px(16), 400), ink, Align::Centre);
        let thick = self.px(4);
        let top = (at.track.top + at.track.bottom - thick) / 2;
        let line = |width: i32| Rect { left: at.track.left, top, right: at.track.left + width, bottom: top + thick };
        s.round_rect(line(at.track.width()), thick / 2, faint);
        if p.length > 0.0 { s.round_rect(line((at.track.width() as f64 * (p.at / p.length).clamp(0.0, 1.0)) as i32), thick / 2, ink) }
        let time = if p.length > 0.0 { format!("{} / {}", clock(p.at), clock(p.length)) } else { clock(p.at) };
        s.text(at.time, &time, &Font::new("Segoe UI", self.px(12), 400), ink, Align::Centre);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use super::super::pages::Pages;
    use super::super::select;
    use crate::decode::{self, samples};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::channel;
    use std::time::Instant;

    const SCREEN: Rect = Rect { left: -1000, top: 0, right: 1000, bottom: 1000 };
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect { Rect { left, top, right, bottom } }

    #[test] fn sizes_and_places() {
        assert_eq!(fit((4000, 2000), (1000, 1000)), (1000, 500)); assert_eq!(fit((100, 50), (1000, 1000)), (100, 50)); assert_eq!(fit((10, 100_000), (800, 600)), (1, 600)); assert_eq!(fit((0, 0), (800, 600)), (1, 1));
        assert_eq!(placed((400, 200), Point { x: 0, y: 500 }, SCREEN), rect(-200, 400, 200, 600)); assert_eq!(placed((400, 200), Point { x: 990, y: 0 }, SCREEN), rect(600, 0, 1000, 200));
        assert_eq!(placed((5000, 200), Point { x: 0, y: 500 }, SCREEN).left, -1000, "the close button stays on the screen");
        let r = rect(100, 100, 500, 400);
        for (edge, by, want) in [
            ((0, 0), (-7, 9), rect(93, 109, 493, 409)), ((1, 0), (50, 50), rect(100, 100, 550, 400)), ((-1, -1), (-50, 20), rect(50, 120, 500, 400)), ((0, 1), (9, -20), rect(100, 100, 500, 380)),
            ((-1, 0), (900, 0), rect(400, 100, 500, 400)), ((1, 1), (-900, -900), rect(100, 100, 200, 150)), ((0, -1), (0, 900), rect(100, 350, 500, 400)),
        ] { assert_eq!(dragged(r, edge, by, (100, 50)), want, "{edge:?}") }
        for (s, want) in [(0.0, "0:00"), (9.99, "0:09"), (75.0, "1:15"), (3600.0, "1:00:00"), (-1.0, "0:00"), (f64::NAN, "0:00")] { assert_eq!(clock(s), want) }
    }
    fn checks(w: u32, h: u32) -> Image { Image { w, h, bgra: (0..w * h).flat_map(|i| { let (x, y) = (i % w, i / w); if (x / 40 + y / 40) % 2 == 0 { [40, 90, 220, 255] } else { [200, 180, 60, 255] } }).collect() } }
    const TEXT: &str = "fn main() {\n    println!(\"Hello\");\n}\n\n// A comment that is so long that it does not fit into this narrow window and has to go on in the next row.\nlet umlauts = \"ÄÖÜ äöü ß\";\n";
    struct Sample { title: &'static str, content: Content, offset: i32, progress: Option<Progress>, size: (i32, i32) }
    /// Pages of 300 x 150, each with this image. None: it could not be drawn.
    fn document(pages: u32, images: Vec<(u32, Option<Image>)>) -> Content {
        let mut p = Pages::new(vec![(300.0, 150.0); pages as usize], channel().0); p.layout(300, 10);
        for (page, image) in images { p.put(page, image, 0, 300) } Content::Pdf(p)
    }
    fn samples() -> Vec<Sample> {
        let s = |title, content, size| Sample { title, content, offset: 0, progress: None, size };
        let card = || Content::Card { icon: Some(checks(256, 200)), lines: ["Budget 2027.xlsx", "Excel worksheet", "1.4 MB", "Monday, 4 January 2027, 9:12", "1 of 3 selected"].map(String::from).to_vec() };
        let code = text::read(TEXT.repeat(9).as_bytes(), true, |_| String::new()).unwrap();
        vec![
            s("Holiday.jpg", Content::Picture { image: checks(388, 291), full: (4000, 3000), drawing: false }, (400, 336)),
            // The end of a page, one that is not there yet, one that will never be.
            Sample { offset: 60, ..s("A very long name of a report that cannot fit into the title of this window.pdf", document(3, vec![(0, Some(checks(300, 150))), (2, None)]), (400, 336)) },
            Sample { offset: 200, ..s("main.rs", Content::Text(code), (400, 336)) },
            s("Loading.heic", Content::Loading, (400, 336)),
            s("Budget 2027.xlsx", card(), (560, 244)),
            Sample { progress: Some(Progress { at: 72.0, length: 225.0, paused: true }), ..s("Song.mp3", card(), (560, 288)) },
            Sample { progress: Some(Progress { at: 4000.0, length: 5000.0, paused: false }), ..s("Film.mp4", Content::Media, (560, 288)) },
            s("empty", Content::Card { icon: None, lines: vec!["empty".into()] }, (360, 196)),
        ]
    }
    impl Sample {
        fn parts(&self) -> Parts { parts(self.size, 96, self.progress.is_some(), self.content.is_framed()) }
        fn with<T>(&self, dark: bool, f: impl FnOnce(&Scene) -> T) -> T {
            let body = self.parts().body; let rows = if let Content::Text(d) = &self.content { text::wrap(&d.lines, columns(body.width(), 96)) } else { vec![] };
            f(&Scene { title: self.title, content: &self.content, rows: &rows, offset: self.offset, behind: None, limits: Room { w: body.width(), h: body.height(), dpi: 96, fixed: true }, progress: self.progress, dpi: 96, dark, on_info: dark, rough: false })
        }
    }
    fn as_image(s: &Surface) -> Image { let (w, h) = s.size(); Image { w: w as u32, h: h as u32, bgra: s.pixels().to_vec() } }
    /// All samples below each other and at last the info panel, light and dark, as RGB.
    fn sheet() -> (u32, u32, Vec<u8>) {
        let all = samples(); let facts = Facts { name: "Holiday.jpg".into(), kind: Some("JPG File".into()), size: Some("2.4 MB".into()), modified: Some("Monday, 4 January 2027, 9:12".into()) };
        let (w, h) = (2 * 576, all.iter().map(|s| s.size.1 + 8).sum::<i32>() + 152);
        let mut to = Surface::new(w, h).unwrap(); to.fill(rect(0, 0, w, h), Color(0xFF80_8080));
        for dark in [false, true] {
            let (left, mut y) = (if dark { 576 } else { 0 }, 0);
            for s in &all {
                let drawn = s.with(dark, |scene| scene.draw(s.size, None)).unwrap(); assert!(drawn.pixels().as_chunks::<4>().0.iter().all(|p| p[3] == 255), "{} is not solid", s.title);
                to.image(&as_image(&drawn), rect(left, y, left + s.size.0, y + s.size.1)); y += s.size.1 + 8;
            }
            let panel = info::draw(&facts.name, &info::lines(&facts, vec![("Dimensions", "4000 \u{D7} 3000".into())]), 96, dark).unwrap(); let (w, h) = panel.size(); to.image(&as_image(&panel), rect(left + 8, y, left + 8 + w, y + h));
        }
        (w as u32, h as u32, to.pixels().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect())
    }
    /// Mean colours of squares of 8 x 8, so that another version of a font makes little difference.
    fn shrunk((w, h, rgb): &(u32, u32, Vec<u8>)) -> (u32, u32, Vec<u8>) {
        let (sw, sh) = (w / 8, h / 8);
        let mean = |i: u32| { let (x, y, c) = (i / 3 % sw * 8, i / 3 / sw * 8, i % 3); (0..64).map(|n| rgb[(((y + n / 8) * w + x + n % 8) * 3 + c) as usize] as u32).sum::<u32>() / 64 };
        (sw, sh, (0..sw * sh * 3).map(|i| mean(i) as u8).collect())
    }
    fn source(name: &str) -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(name) }
    fn store(name: &str, (w, h, rgb): &(u32, u32, Vec<u8>)) {
        let file = source(name); std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), *w, *h); e.set_color(png::ColorType::Rgb); e.write_header().unwrap().write_image_data(rgb).unwrap();
    }
    const STORED: &str = "src/agent/ql/testdata/preview.png";
    #[test] #[ignore = "stores new pictures after a wanted change; look at target/ql-preview.png before you keep them"]
    fn store_the_drawings() { let s = sheet(); store("../../target/ql-preview.png", &s); store(STORED, &shrunk(&s)) }
    #[test] fn drawings_look_as_stored() {
        let (w, h, now) = shrunk(&sheet());
        let mut r = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(source(STORED)).unwrap())).read_info().unwrap();
        let mut before = vec![0; r.output_buffer_size().unwrap()]; let info = r.next_frame(&mut before).unwrap();
        assert_eq!((info.width, info.height), (w, h));
        let far = now.iter().zip(&before).filter(|(a, b)| a.abs_diff(**b) > 40).count();
        if far * 400 > now.len() { store("../../target/ql-preview-now.png", &sheet()); panic!("{far} of {} values differ, see target/ql-preview-now.png", now.len()) }
    }

    // ---- Cards must stay as they are, pixel for pixel. Both tests need `MBW_QL_CARDS=folder`, also for other drawing code than the one that stored them ----

    /// Width, height and RGBA.
    type Drawing = (u32, u32, Vec<u8>);
    /// Kind, icon, lines, what the bar shows, size of the window at 100 %.
    type Card = (&'static str, Option<Image>, &'static [&'static str], Option<Progress>, (i32, i32));
    /// Round, with a soft edge and a transparent background, as icons are.
    fn disc(size: u32) -> Image {
        let r = size as f32 / 2.0;
        let pixel = |i: u32| { let (x, y) = ((i % size) as f32 + 0.5 - r, (i / size) as f32 + 0.5 - r); let a = ((r - x.hypot(y)) / 9.0).clamp(0.0, 1.0); [220.0, 150.0, 40.0, 255.0].map(|c| (c * a) as u8) };
        Image { w: size, h: size, bgra: (0..size * size).flat_map(pixel).collect() }
    }
    /// All kinds of cards at 96, 120 and 144 dpi, light and dark. `Scene` is filled in only here.
    fn cards() -> impl Iterator<Item = (String, Drawing)> {
        const LOCKED: &str = "This file is protected, or another program is using it.";
        const DAY: &str = "Monday, 4 January 2027, 9:12";
        const LONG: &str = "Minutes of the meeting about the second draft of the budget for the coming year, with all remarks and corrections (final version, really).docx";
        let (card, bar, sound) = ((560, 244), (560, 288), |at, length, paused| Some(Progress { at, length, paused }));
        let kinds: [Card; 14] = [
            ("thumbnail", Some(checks(256, 170)), &["Report.docx", "Microsoft Word Document", "1.4 MB", DAY], None, card),
            ("tall thumbnail", Some(checks(181, 256)), &["Report.docx", "Microsoft Word Document", "1.4 MB", DAY], None, card),
            ("icon", Some(disc(256)), &["Archive.zip", "Compressed (zipped) Folder", "22 bytes", DAY], None, card),
            ("small icon", Some(disc(48)), &["Archive.zip", "ZIP File", "22 bytes", DAY], None, card),
            ("all lines", Some(disc(256)), &["Budget 2027.xlsx", "Excel worksheet", "1.4 MB", DAY, "1 of 3", "Not downloaded", "Reading this file takes too long."], None, card),
            ("folder", Some(disc(256)), &["Holiday", "File folder", "12 items, 3.4 GB", DAY], None, card),
            ("folder not counted yet", Some(disc(256)), &["Holiday", "File folder", DAY], None, card),
            ("sound paused", Some(disc(256)), &["Song.mp3", "MP3 File", "5.9 MB", DAY], sound(72.0, 225.0, true), bar),
            ("sound without length", Some(disc(256)), &["Radio.mp3", "MP3 File", "5.9 MB", DAY], sound(4000.0, 0.0, false), bar),
            ("empty", None, &[], None, card),
            ("loading", None, &["Holiday.jpg", "Loading\u{2026}"], None, card),
            ("long name", Some(disc(256)), &[LONG, "Microsoft Word Document", "1.4 MB", DAY, LOCKED], None, card),
            ("made small", Some(checks(256, 170)), &[LONG, "Microsoft Word Document", "1.4 MB", DAY], None, (360, 196)),
            ("made big", Some(checks(256, 170)), &["Song.mp3", "MP3 File", "5.9 MB", DAY], sound(200.0, 225.0, false), (901, 603)),
        ];
        kinds.into_iter().flat_map(|(kind, icon, lines, progress, (w, h))| {
            let content = Content::Card { icon, lines: lines.iter().map(|l| l.to_string()).collect() };
            [(96, false), (96, true), (120, false), (120, true), (144, false), (144, true)].into_iter().map(move |(dpi, dark)| {
                let scene = Scene { title: lines.first().unwrap_or(&""), content: &content, rows: &[], offset: 0, behind: None, limits: Room::default(), progress, dpi, dark, on_info: false, rough: false };
                // As in the window, over an older drawing. Nothing of it may be left.
                let mut old = Surface::new(px(w, dpi), px(h, dpi)).unwrap(); old.pixels_mut().fill(0x7F);
                let drawn = scene.draw((px(w, dpi), px(h, dpi)), Some(old)).unwrap();
                let (w, h) = drawn.size();
                (format!("{kind} {dpi} {}", if dark { "dark" } else { "light" }), (w as u32, h as u32, drawn.pixels().as_chunks::<4>().0.iter().flat_map(|[b, g, r, a]| [*r, *g, *b, *a]).collect()))
            })
        })
    }
    fn to_png((w, h, rgba): &Drawing) -> Vec<u8> {
        let mut file = vec![];
        let mut e = png::Encoder::new(&mut file, *w, *h); e.set_color(png::ColorType::Rgba); let mut e = e.write_header().unwrap(); e.write_image_data(rgba).unwrap(); e.finish().unwrap();
        file
    }
    fn from_png(file: &[u8]) -> Drawing {
        let mut r = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut rgba = vec![0; r.output_buffer_size().unwrap()]; let i = r.next_frame(&mut rgba).unwrap(); assert_eq!((i.color_type, i.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
        (i.width, i.height, rgba)
    }
    fn difference(before: &Drawing, now: &Drawing) -> Option<String> {
        if (before.0, before.1) != (now.0, now.1) { return Some(format!("{} x {} instead of {} x {}", now.0, now.1, before.0, before.1)) }
        let wrong: Vec<u32> = (0..).zip(before.2.chunks(4).zip(now.2.chunks(4))).filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
        wrong.first().map(|i| format!("{} pixels, the first at {}, {}", wrong.len(), i % now.0, i / now.0))
    }
    fn card_folder() -> Option<PathBuf> { let dir = std::env::var_os("MBW_QL_CARDS").map(PathBuf::from); if dir.is_none() { println!("skipped: MBW_QL_CARDS does not name a folder") } dir }
    #[test] #[ignore = "stores the cards of the present code in the folder MBW_QL_CARDS, once, before the drawing code changes"]
    fn store_the_cards() {
        let Some(dir) = card_folder() else { return };
        std::fs::create_dir_all(&dir).unwrap();
        // Never over older ones: running all ignored tests with new code would destroy what it is compared with.
        for (name, d) in cards() { std::io::Write::write_all(&mut std::fs::File::create_new(dir.join(name + ".png")).expect("the folder has cards already, they are kept"), &to_png(&d)).unwrap() }
    }
    #[test] #[ignore = "compares every pixel with the cards in the folder MBW_QL_CARDS"]
    fn cards_are_exactly_as_stored() {
        let Some(dir) = card_folder() else { return };
        let (mut all, mut wrong) = (0, vec![]);
        for (name, now) in cards() {
            all += 1;
            let before = from_png(&std::fs::read(dir.join(format!("{name}.png"))).unwrap_or_else(|e| panic!("{name}: {e}. `store_the_cards` of the old code comes first")));
            let Some(d) = difference(&before, &now) else { continue };
            std::fs::create_dir_all(dir.join("now")).unwrap(); std::fs::write(dir.join(format!("now/{name}.png")), to_png(&now)).unwrap();
            wrong.push(format!("{name}: {d}"));
        }
        assert!(wrong.is_empty(), "{} of {all} cards differ, see the folder `now`:\n{}", wrong.len(), wrong.join("\n"));
        println!("{all} cards, every pixel is the same");
    }
    #[test] fn one_changed_pixel_is_noticed() {
        let (_, card) = cards().next().unwrap();
        assert_eq!(difference(&from_png(&to_png(&card)), &card), None, "storing loses nothing");
        for i in [0, card.2.len() / 2 + 1, card.2.len() - 1] { let mut other = card.clone(); other.2[i] ^= 1; let at = i as u32 / 4; assert_eq!(difference(&card, &other).unwrap(), format!("1 pixels, the first at {}, {}", at % card.0, at / card.0)) }
    }

    #[test] fn zones() {
        let zone = |i: usize, p: (i32, i32)| { let s = &samples()[i]; s.with(false, |scene| scene.zone(&s.parts(), s.size, Point { x: p.0, y: p.1 })) };
        const PICTURE: usize = 0; const PDF: usize = 1; const TEXT: usize = 2; const CARD: usize = 4; const SOUND: usize = 5; const FILM: usize = 6;
        for (sample, p, want) in [
            (PICTURE, (20, 18), Zone::Close), (PICTURE, (200, 18), Zone::Title), (PICTURE, (361, 18), Zone::Title), (PICTURE, (362, 18), Zone::Info), (PICTURE, (393, 33), Zone::Info), (PICTURE, (380, 34), Zone::Title), (PICTURE, (200, 100), Zone::Body), (PICTURE, (385, 100), Zone::Body),
            // The margin is the grip.
            (PICTURE, (5, 100), Zone::Edge(-1, 0)), (PICTURE, (6, 100), Zone::Body), (PICTURE, (394, 100), Zone::Edge(1, 0)), (PICTURE, (398, 330), Zone::Edge(1, 1)), (PICTURE, (390, 333), Zone::Edge(1, 1)), (PICTURE, (2, 2), Zone::Edge(-1, -1)), (PICTURE, (200, 330), Zone::Edge(0, 1)), (PICTURE, (380, 5), Zone::Edge(0, -1)),
            (PDF, (385, 100), Zone::ScrollBar), (PDF, (379, 100), Zone::Body), (TEXT, (385, 100), Zone::ScrollBar), (TEXT, (300, 100), Zone::Body),
            (CARD, (553, 100), Zone::Body), (CARD, (535, 18), Zone::Title), (CARD, (554, 100), Zone::Body), (CARD, (555, 100), Zone::Edge(1, 0)),
            (SOUND, (20, 266), Zone::Play), (SOUND, (200, 266), Zone::Track), (SOUND, (500, 266), Zone::Body), (SOUND, (200, 100), Zone::Body), (FILM, (200, 100), Zone::Play), (FILM, (200, 260), Zone::Track), (FILM, (20, 260), Zone::Play), (FILM, (535, 18), Zone::Info),
        ] { assert_eq!(zone(sample, p), want, "{sample} {p:?}") }
    }
    #[test] fn the_thumb_reaches_both_ends_and_nothing_scrolls_for_a_pixel() {
        let body = rect(6, 36, 394, 330); let of = |c: &Content, offset| Scene { title: "", content: c, rows: &[], offset, behind: None, limits: Room::default(), progress: None, dpi: 96, dark: false, on_info: false, rough: false }.thumb(body);
        let c = document(20, vec![]); let all = 20 * 160 - 10; assert_eq!(of(&c, 0), Some((0, 294 * 294 / all))); assert_eq!(of(&c, all - 294), Some((294 - 294 * 294 / all, 294 * 294 / all))); assert_eq!(of(&document(5000, vec![]), 5000 * 160 - 10 - 294), Some((270, 24)), "it can always be seen");
        // Rounding makes some pages taller than their window.
        for (h, scrolls) in [(290.0, false), (294.0, false), (298.0, false), (299.0, true)] { let mut p = Pages::new(vec![(300.0, h)], channel().0); p.layout(300, 10); assert_eq!(of(&Content::Pdf(p), 0).is_some(), scrolls, "{h}") }
        assert_eq!(of(&Content::Loading, 0), None);
    }
    /// The biggest body: main monitor, second monitor.
    #[test] fn contents_get_most_of_the_screen() {
        for (work, dpi, want, film) in [(rect(0, 0, 3440, 1380), 120, (3080, 1244), 1189), (rect(-3840, -300, 0, 1788), 144, (3438, 1899), 1833)] {
            let r = room(work, dpi, false); assert_eq!((r, room(work, dpi, true).h), (Room { w: want.0, h: want.1, dpi, fixed: false }, film));
            let whole = around(dpi, false, true); let b = parts((want.0 + whole.0, want.1 + whole.1), dpi, false, true).body; assert_eq!((b.width(), b.height()), want);
        }
        let tiny = room(rect(0, 0, 9, 9), 96, true); assert_eq!((tiny.w, tiny.h), (1, 1));
    }

    // ---- The window without showing it. Its monitors are made up ----

    const MAIN: Monitor = Monitor { handle: 1, rect: Rect { left: 0, top: 0, right: 3440, bottom: 1440 }, work: Rect { left: 0, top: 0, right: 3440, bottom: 1380 }, dpi: 120, primary: true };
    const SECOND: Monitor = Monitor { handle: 2, rect: Rect { left: -3840, top: -325, right: 0, bottom: 1835 }, work: Rect { left: -3840, top: -325, right: 0, bottom: 1763 }, dpi: 144, primary: false };
    fn with_view(name: &'static str, f: impl FnOnce(&mut View) + Send + 'static) { super::super::tests::on_own_desktop(name, move || { let mut v = View::new().unwrap(); v.pointer = || None; f(&mut v) }) }
    fn give(v: &mut View, c: Content, m: Monitor) -> (i32, i32) { (v.rows, v.columns, v.offset, v.content) = (vec![], 0, 0, c); v.arrange(m, false); (v.at.width(), v.at.height()) }
    fn lines(n: usize) -> Content { Content::Text(text::read((0..n).map(|i| format!("{i} {}\n", "some words that fill the line ".repeat(i % 12))).collect::<String>().as_bytes(), false, |_| String::new()).unwrap()) }
    fn table(columns: usize) -> Content { Content::Text(text::read(format!("{}\n", "7,".repeat(columns / 2)).repeat(200).as_bytes(), false, |_| String::new()).unwrap()) }
    /// `n` pages of A4, as Word makes them.
    fn a4(n: usize) -> Content { Content::Pdf(Pages::new(vec![(793.76, 1122.56); n], channel().0)) }

    #[test] fn windows_have_the_size_of_their_contents() {
        with_view("MacButWindows.ql.sizes", |v| {
            let picture = |w, h| Content::Picture { image: Image { w: 1, h: 1, bgra: vec![0; 4] }, full: (w, h), drawing: false };
            for (c, main, second) in [
                (&(|| picture(4000, 3000)) as &dyn Fn() -> Content, (1675, 1297), (2550, 1962)), (&|| picture(1920, 1080), (2228, 1297), (2898, 1683)), (&|| picture(640, 480), (816, 653), (978, 783)), (&|| picture(16, 16), (466, 253), (558, 303)),
                (&|| a4(1), (896, 1297), (1361, 1962)), (&|| a4(12), (896, 1297), (1361, 1962)), (&|| lines(40), (1177, 1297), (1491, 1962)), (&|| table(100), (1177, 1297), (1491, 1962)), (&|| table(140), (1617, 1297), (2051, 1962)), (&|| picture(1280, 9000), (1616, 1297), (1909, 1962)), (&|| Content::Card { icon: None, lines: vec![] }, (700, 305), (840, 366)),
            ] { for (m, want) in [(MAIN, main), (SECOND, second)] {
                let size = give(v, c(), m); assert_eq!(size, want); assert_eq!(v.at.intersect(&m.work), Some(v.at)); assert!((v.at.left + v.at.right - m.work.left - m.work.right).abs() <= 1, "in the middle");
                assert_eq!(v.drawn.as_ref().unwrap().size(), size);
            } }
            let short = give(v, Content::Text(text::read(b"one line", false, |_| String::new()).unwrap()), MAIN); assert_eq!(short, (1177, 525 + 45 + 8), "a short text is no narrow strip"); assert_eq!(v.last(), 0);
            // Up to the whole work area, if the user wants it. A card never cares.
            v.size = Some((9000, 9000)); assert_eq!(give(v, a4(3), MAIN), (3440, 1380)); assert_eq!(give(v, Content::Card { icon: None, lines: vec![] }, MAIN), (700, 305)); v.size = Some((900, 700)); assert_eq!(give(v, a4(3), MAIN), (900, 700)); assert_eq!(give(v, lines(9), SECOND), (1080, 840), "it goes along with the scale");
        })
    }
    #[test] fn the_reading_place_stays_when_the_window_changes() {
        with_view("MacButWindows.ql.place", |v| {
            for (is_text, c) in [(false, a4(40)), (true, lines(900))] {
                give(v, c, MAIN); assert_eq!(v.place(), if is_text { Place::Row { line: 0, from: 0, part: -23.0 / 28.0 } } else { Place::Page(0, 0.0) });
                // What stands at the upper edge: a page, or a line and how far into it.
                let seen = |v: &View| match v.place() { Place::Page(p, part) => (p as usize, part), Place::Row { line, from, .. } => (line, from as f64), Place::Top => panic!() };
                let step = if is_text { px(LINE, 120) * 777 + px(PAD.1, 120) } else { 19 * 1200 + 500 }; v.offset = step; let (first, before) = (v.offset, seen(v));
                // By an edge, in many small steps: it does not creep away. The drag begins with the place.
                let (at, place) = (v.at, v.place()); v.drag = Some(Drag::Window { zone: Zone::Edge(1, 0), from: Point::default(), rect: at, place });
                for by in (0..=60).chain((0..60).rev()) { v.at.right = at.right + by * 9; v.size = Some((v.at.width(), v.at.height())); v.lay_out(v.place()) }
                assert_eq!((v.offset, seen(v)), (first, before)); v.at.right = at.left + 600; v.size = Some((600, v.at.height())); v.lay_out(v.place());
                let now = seen(v); assert_eq!(now.0, before.0); if is_text { assert!(now.1 <= before.1 && now.1 > before.1 - 60.0, "{now:?} {before:?}") } else { assert!((now.1 - before.1).abs() < 0.002) }
                // On a monitor with another scale, and back.
                (v.drag, v.size) = (None, None); v.arrange(MAIN, false); let (offset, here) = (v.offset, seen(v)); v.arrange(SECOND, false); assert!(v.offset != offset && v.dpi == 144); let there = seen(v); assert_eq!(there.0, here.0); v.arrange(MAIN, false); assert!((v.offset - offset).abs() <= if is_text { px(LINE, 120) } else { 1 }, "{offset} {}", v.offset);
                // At the end, a smaller document does not leave the window empty.
                v.offset = v.last(); v.size = Some((3000, 700)); v.arrange(MAIN, false); assert!(v.offset <= v.last());
            }
        })
    }
    #[test] fn a_whole_web_page_scrolls_as_one_picture() {
        with_view("MacButWindows.ql.strip", |v| {
            // Every line has a colour of its own.
            let strip = |k: i32| { let (w, h) = (50 * k, 750 * k); Content::Picture { image: Image { w: w as u32, h: h as u32, bgra: (0..w * h).flat_map(|i| [(i / w / k) as u8, (i / w / k / 256) as u8, 0, 255]).collect() }, full: (200, 3000), drawing: false } };
            let line = |v: &View| { let (s, b) = (v.drawn.as_ref().unwrap(), v.parts().body); let i = (((b.top + 20) * s.size().0 + b.left + b.width() / 2) * 4) as usize; let p = &s.pixels()[i..]; (i32::from(p[0]) + 256 * i32::from(p[1]), (v.offset + 20) * 750 / v.height()) };
            assert_eq!(give(v, strip(5), MAIN), (466, 1297)); assert_eq!((v.height(), v.last(), v.ask()), (3750, 3750 - 1244, None)); assert_eq!(line(v), (4, 4));
            for offset in [1000, i32::MAX] { v.scroll_to(offset); let (seen, want) = line(v); assert!((seen - want).abs() <= 1, "{seen} {want}"); } assert_eq!(v.offset, 3750 - 1244); v.wheel(120); assert_eq!(v.offset, 3750 - 1244 - px(100, 120));
            // The place stays when the window changes, and when the picture for the new size comes.
            v.scroll_to(1500); v.visible = true; let at = v.at; let edge = Drag::Window { zone: Zone::Edge(1, 0), from: Point::default(), rect: at, place: v.place() }; v.drag = Some(edge); v.move_to(Rect { right: at.right + 50, ..at }, Zone::Edge(1, 0), v.place()); assert!(v.is_stretched()); assert_eq!((v.height(), v.offset), (7500, 3000)); let (seen, want) = line(v); assert!((seen - want).abs() <= 1, "{seen} {want}");
            v.drag = None; assert_eq!(v.ask(), Some(ViewEvent::Again)); v.content = strip(10); v.arrange(MAIN, false); assert_eq!((v.height(), v.offset, v.ask()), (7500, 3000, None));
            // Another file begins at its beginning.
            v.begin(Facts::default()); v.content = strip(10); v.arrange(MAIN, false); assert_eq!(v.offset, 0);
        })
    }
    #[test] fn pictures_with_clear_parts_can_be_seen_on_every_desktop() {
        // `clear` of a hundred lines are not drawn.
        let image = |clear: u32, ink: [u8; 4]| Image { w: 100, h: 100, bgra: (0..10_000).flat_map(|i| if i / 100 < clear { [0; 4] } else { ink }).collect() };
        let (dark, light, half) = ([20, 20, 20, 255], [250, 240, 230, 255], [150, 150, 150, 150]);
        for (what, i, want) in [("black writing", image(90, dark), Some(WHITE)), ("white writing", image(90, light), Some(BLACK)), ("white, half clear", image(90, half), Some(BLACK)), ("a photo", image(0, dark), None), ("a white page", image(0, light), None), ("round corners", image(4, light), None), ("nothing at all", image(100, dark), Some(WHITE)), ("a white shadow", image(50, [90; 4]), Some(BLACK)), ("empty", Image { w: 0, h: 0, bgra: vec![] }, None)] { assert_eq!(behind(&i), want, "{what}") }
        // White writing beside many blue bars.
        let mut chart = image(60, [196, 130, 59, 255]); chart.bgra[..2000].fill(255); assert_eq!(behind(&chart), Some(BLACK)); chart.bgra.as_chunks_mut::<4>().0[..500].fill(dark); assert_eq!(behind(&chart), Some(WHITE));
        with_view("MacButWindows.ql.clear", move |v| {
            let page = |v: &View| { let (s, b) = (v.drawn.as_ref().unwrap(), v.parts().body); let i = (((b.top + 20) * s.size().0 + b.left + 20) * 4) as usize; Color(u32::from_le_bytes(s.pixels()[i..i + 4].try_into().unwrap())) }; let picture = |image| Content::Picture { image, full: (100, 100), drawing: false };
            v.show(Win::default(), "a.png", picture(image(90, dark))); for is_dark in [false, true] { v.dark = is_dark; v.render(); assert_eq!(page(v), WHITE) } v.show(Win::default(), "b.png", picture(image(90, light))); for is_dark in [false, true] { v.dark = is_dark; v.render(); assert_eq!(page(v), BLACK) }
            v.show(Win::default(), "c.png", picture(image(0, dark))); for is_dark in [false, true] { v.dark = is_dark; v.render(); assert_eq!(page(v), if is_dark { BLACK } else { WHITE }) } v.show(Win::default(), "a.png", picture(image(90, dark))); v.show(Win::default(), "d.txt", lines(3)); v.dark = true; v.render(); assert_eq!(page(v), BLACK);
        })
    }
    /// Made for a monitor with another scale, on the only one that is really there.
    #[test] fn another_scale_changes_the_window() {
        with_view("MacButWindows.ql.scale", |v| {
            let (w, here) = (v.w, monitors::of_window(v.w)); let other = Monitor { handle: 77, dpi: here.dpi * 6 / 5, ..here }; let picture = || Content::Picture { image: Image { w: 1, h: 1, bgra: vec![0; 4] }, full: (600, 400), drawing: false };
            let right = give(v, picture(), here); for message in [WM_DPICHANGED, WM_DISPLAYCHANGE] { assert_ne!(give(v, picture(), other), right); v.visible = true; assert_eq!(v.on_window(w, message, 0, 0), (Some(0), Some(ViewEvent::Again))); assert_eq!(((v.at.width(), v.at.height()), v.dpi, v.on), (right, here.dpi, here)) }
            // A size set by hand, and the title is pulled until only the pointer is on the other monitor. Let go there, the window belongs to this one. It must not grow each time.
            let hand = Some((1077, 997)); v.size = hand; v.arrange(here, false); for _ in 0..3 {
                let by = |n: i32| (n as f64 * 1.2).round() as i32; let r = v.at; (v.dpi, v.size, v.at) = (other.dpi, v.size.map(|(w, h)| (by(w), by(h))), Rect { right: r.left + by(r.width()), bottom: r.top + by(r.height()), ..r });
                v.let_go(Drag::Window { zone: Zone::Title, from: Point::default(), rect: r, place: Place::Top }); assert_eq!((v.size, v.dpi, v.at.width(), v.at.height()), (hand, here.dpi, 1077, 997));
            }
            // The pointer comes to this monitor, and the window with it.
            (v.dpi, v.size) = (other.dpi, Some((1292, 1196))); v.follow_dpi(Zone::Title, Point { x: here.work.left + 500, y: here.work.top + 500 }, Place::Top); assert_eq!((v.size, v.dpi), (hand, here.dpi));
        })
    }
    #[test] fn a_dragged_edge_stretches_and_then_asks_for_something_sharp() {
        with_view("MacButWindows.ql.ask", |v| {
            let (ask, asked) = channel(); give(v, Content::Pdf(Pages::new(vec![(793.76, 1122.56); 5], ask)), MAIN); let next = || asked.try_iter().last().map(|l: Vec<_>| l.iter().map(|w: &super::super::pages::Wanted| (w.page, w.w)).collect::<Vec<_>>());
            assert_eq!(v.ask(), None); assert_eq!(next(), Some(vec![(0, 880), (1, 880)])); let edge = Some(Drag::Window { zone: Zone::Edge(1, 1), from: Point::default(), rect: v.at, place: Place::Top });
            v.drag = edge; v.at.right += 100; v.size = Some((v.at.width(), v.at.height())); v.lay_out(Place::Top); v.ask(); assert_eq!(next(), None); v.drag = None; v.ask(); assert_eq!(next(), Some(vec![(0, 980), (1, 980)]));
            // A picture: only if its size is known, and not while the mouse holds the window.
            v.size = None; let picture = |w: u32, h: u32, full| Content::Picture { image: Image { w, h, bgra: vec![0; (w * h * 4) as usize] }, full, drawing: false };
            give(v, picture(800, 600, (640, 480)), MAIN); assert_eq!(v.ask(), None); give(v, picture(640, 480, (640, 480)), MAIN); assert_eq!(v.ask(), Some(ViewEvent::Again)); v.drag = edge; assert_eq!(v.ask(), None); v.drag = Some(Drag::Button(Zone::Body)); assert_eq!(v.ask(), None); v.drag = None;
            give(v, picture(640, 480, (0, 0)), MAIN); assert_eq!(v.ask(), None);
        })
    }
    #[test] fn a_hidden_window_keeps_nothing() {
        with_view("MacButWindows.ql.hide", |v| {
            give(v, lines(900), MAIN); let here = Point { x: 5, y: 5 }; (v.visible, v.centre, v.size, v.on_info, v.tracked, v.facts.name) = (true, Some(here), Some((900, 700)), true, true, "a.txt".into()); v.drag = Some(Drag::Window { zone: Zone::Title, from: here, rect: v.at, place: Place::Top }); v.show_info(); assert!(v.info.visible);
            v.hide(); assert!(!v.info.visible && !v.visible && !v.on_info && !v.tracked && v.centre.is_none() && v.size.is_none() && v.drag.is_none() && v.drawn.is_none() && v.rows.is_empty() && v.columns == 0 && v.facts == Facts::default()); assert!(matches!(&v.content, Content::Card { icon: None, lines } if lines.is_empty()));
            // Messages that come too late.
            let w = v.w; for (m, wp) in [(WM_TIMER, HOVER), (WM_TIMER, TICK), (WM_MOUSELEAVE, 0), (WM_LBUTTONUP, 0), (WM_CAPTURECHANGED, 0), (WM_DISPLAYCHANGE, 0)] { assert_eq!(v.on_window(w, m, wp, 0).1, None); assert!(!v.visible && !v.info.visible && unsafe { !IsWindowVisible(w.h()).as_bool() }, "{m:#x} {wp}") }
        })
    }
    #[test] fn another_colour_of_windows_is_noticed() {
        with_view("MacButWindows.ql.dark", |v| {
            let w = v.w; give(v, Content::Loading, MAIN); let now = gdi::apps_use_dark(); v.dark = !now; assert_eq!(v.on_window(w, WM_SETTINGCHANGE, 0, 0), (None, None), "it is not shown"); assert_eq!(v.dark, !now);
            v.render(); let other = v.drawn.as_ref().unwrap().pixels().to_vec(); v.visible = true; v.title = "a.txt".into(); assert_eq!(v.on_window(w, WM_SETTINGCHANGE, 0, 0), (Some(0), None)); assert_eq!((v.dark, v.title.as_str()), (now, "a.txt")); assert_ne!(v.drawn.as_ref().unwrap().pixels(), other);
            assert_eq!(v.on_window(w, WM_SETTINGCHANGE, 0, 0), (None, None), "nothing has changed");
        })
    }

    // ---- Whole windows for a person to look at, and how fast they are ----

    /// A landscape. As a picture file, but not packed, which would take long without optimizing.
    pub fn photo(w: u32, h: u32) -> Vec<u8> {
        let ridge = |x: f32, n: f32| 0.05 * (x * 6.0 + n).sin() + 0.025 * (x * 17.0 + 3.0 * n).sin() + 0.008 * (x * 61.0 + n).sin();
        bitmap(w, h, |x, y| {
            let (u, v, noise) = (x as f32 / w as f32, y as f32 / h as f32, ((x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761) >> 28) as f32 - 8.0);
            let mirror = if v > 0.74 { 1.48 - v + 0.004 * (v * 900.0).sin() } else { v };
            let [r, g, b] = if ((u - 0.7) * 1.333).hypot(mirror - 0.22) < 0.045 { [255.0, 244.0, 214.0] } else if mirror > 0.66 + ridge(u, 5.0) * 0.6 { [38.0, 62.0, 52.0] } else if mirror > 0.52 + ridge(u, 2.0) { [74.0, 104.0, 118.0] } else if mirror > 0.42 + ridge(u, 0.0) { [134.0, 158.0, 178.0] } else { [110.0 + 300.0 * mirror, 160.0 + 130.0 * mirror, 222.0 - 40.0 * mirror] };
            let k = if v > 0.74 { 0.8 } else { 1.0 };
            [b, g, r].map(|c| (c * k + noise * 0.7).clamp(0.0, 255.0) as u8)
        })
    }
    fn bitmap(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut b = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0".to_vec(); b.extend(w.to_le_bytes()); b.extend((-(h as i32)).to_le_bytes()); b.extend([1, 0, 32, 0]); b.extend([0; 24]); b.reserve((w * h * 4) as usize);
        for y in 0..h { for x in 0..w { let [blue, green, red] = pixel(x, y); b.extend([blue, green, red, 255]) } } b
    }
    /// A settings window at 100 %, with small writing.
    fn screenshot() -> Vec<u8> {
        let mut s = Surface::new(640, 420).unwrap(); s.fill(rect(0, 0, 640, 420), Color(0xFFF7_F7F7)); s.fill(rect(0, 0, 180, 420), Color(0xFFEC_ECEC)); let f = |n, bold| Font::new("Segoe UI", n, bold);
        for (i, t) in ["General", "Displays", "Sound", "Keyboard", "Printers", "Network", "Users"].iter().enumerate() { let y = 48 + 30 * i as i32; if i == 3 { s.round_rect(rect(8, y, 172, y + 28), 5, Color(0xFF00_67C0)) } s.text(rect(20, y, 170, y + 28), t, &f(13, 400), if i == 3 { WHITE } else { Color(0xFF1A_1A1A) }, Align::Left); }
        s.text(rect(204, 12, 620, 44), "Keyboard", &f(20, 600), Color(0xFF1A_1A1A), Align::Left);
        for (i, (a, b)) in [("Key repeat rate", "Fast"), ("Delay until repeat", "Short"), ("Use F1, F2, etc. as standard function keys", "Off"), ("Adjust brightness in low light", "On"), ("Press the globe key to", "Change input source"), ("Keyboard navigation", "Off")].iter().enumerate() {
            let y = 60 + 46 * i as i32; s.round_rect(rect(204, y, 620, y + 40), 6, WHITE); s.text(rect(216, y, 500, y + 40), a, &f(12, 400), Color(0xFF1A_1A1A), Align::Left); s.text(rect(440, y, 608, y + 40), b, &f(12, 400), Color(0xFF6B_6B6B), Align::Right);
        }
        s.text(rect(204, 344, 620, 364), "The quick brown fox jumps over the lazy dog. 0123456789", &f(11, 400), Color(0xFF6B_6B6B), Align::Left);
        as_file(&s)
    }
    fn as_file(s: &Surface) -> Vec<u8> { let (w, h) = s.size(); bitmap(w as u32, h as u32, |x, y| { let i = ((y as i32 * w + x as i32) * 4) as usize; [s.pixels()[i], s.pixels()[i + 1], s.pixels()[i + 2]] }) }
    /// A whole web page that somebody saved as one picture.
    pub fn web_page() -> Vec<u8> {
        let (text, font) = (PROSE.repeat(28), Font::new("Segoe UI", 17, 400)); let mut s = Surface::new(1280, 9000).unwrap(); s.fill(rect(0, 0, 1280, 9000), WHITE); s.fill(rect(0, 0, 1280, 80), Color(0xFF14_3454)); s.text(rect(60, 0, 1200, 80), "The Old Mill", &Font::new("Segoe UI", 30, 600), WHITE, Align::Left);
        for (i, r) in text::wrap(&[text], 140).iter().cycle().take(330).enumerate() { s.text(rect(60, 110 + 26 * i as i32, 1240, 136 + 26 * i as i32), &PROSE.repeat(28)[r.from..r.to], &font, Color(0xFF22_2222), Align::Left); } as_file(&s)
    }
    const PROSE: &str = "The cooperative was founded in the spring of 1987 by eleven families who wanted to renovate the old mill beside the river and live there together. Since then the house has been rebuilt twice, the garden has grown by a third, and the number of members has risen to forty-two. This report describes the past year, explains the accounts, and lists the decisions which the general meeting has to take in April. ";
    pub fn page_of_text(n: usize) -> (u32, u32, String) {
        let mut draw = format!("BT /F1 18 Tf 72 762 Td (Annual report, part {}) Tj /F1 11 Tf 0 -34 Td 15 TL ", n + 1);
        for paragraph in 0..7 { let words = PROSE.split_at(PROSE.find(". ").unwrap() + 2); let text = if (n + paragraph).is_multiple_of(2) { PROSE.to_owned() } else { format!("{}{}", words.1, words.0) }; for r in text::wrap(std::slice::from_ref(&text), 88) { draw += &format!("({}) Tj T* ", text[r.from..r.to].trim()) } draw += "T* " }
        (595, 842, draw + &format!("ET BT /F1 9 Tf 290 40 Td ({}) Tj ET", n + 1))
    }
    fn slide(n: usize) -> (u32, u32, String) {
        let bars: String = (0..6).map(|i| format!("0.13 0.45 0.72 rg {} 90 50 {} re f ", 520 + 66 * i, 60 + 37 * ((i + n) % 6))).collect();
        (960, 540, format!("0.96 0.97 0.98 rg 0 0 960 540 re f 0.08 0.2 0.33 rg 0 440 960 100 re f 1 g BT /F1 38 Tf 60 475 Td (Members and rent, {}) Tj ET 0.1 g BT /F1 24 Tf 60 370 Td 44 TL (Forty-two members) Tj T* (Rent rises by 2.1 percent) Tj T* (Two flats are free) Tj T* (New roof in autumn) Tj ET {bars}", 2024 + n))
    }

    /// An upright page, then double pages and a table that lies on its side.
    fn mixed_pages() -> Vec<(u32, u32, String)> {
        let table: String = (0..24).map(|row| format!("BT /F1 10 Tf 50 {} Td (10{row:02}   Marlene Vandenberg   Long Mill Road {row}   10{row:02}7 Springfield   +49 30 00{row:02}791   rent {}.40   heating {}.10   paid by transfer, no reminder) Tj ET ", 540 - 20 * row, 610 + 7 * row, 60 + row)).collect();
        let double = |n: usize| (1191, 842, format!("q {} Q q 1 0 0 1 595 0 cm {} Q", page_of_text(n).2, page_of_text(n + 1).2)); vec![page_of_text(0), double(1), (842, 595, table), double(3)]
    }
    /// Drawn on nothing, as most drawings are.
    fn drawing(ink: &str) -> String {
        let bars: String = (0..6).map(|i| format!("<rect x='{}' y='{}' width='60' height='{}' fill='#3b82c4'/><text x='{}' y='345' font-size='14'>{}</text>", 60 + 90 * i, 320 - 40 * (i + 1), 40 * (i + 1), 72 + 90 * i, 2021 + i)).collect();
        format!("<svg xmlns='http://www.w3.org/2000/svg' width='620' height='380' font-family='Segoe UI' fill='{ink}'><text x='60' y='40' font-size='22'>Members of the cooperative</text>{bars}<rect x='50' y='320' width='540' height='2'/></svg>")
    }

    /// Opens a file and keeps its PDF, so that the pages at every place can be drawn. The window is not shown.
    struct Sampler<'a> { v: &'a mut View, d: samples::Folder, reader: Option<decode::Reader> }
    impl Sampler<'_> {
        fn content(&mut self, name: &str, bytes: impl AsRef<[u8]>, m: Monitor) -> Content {
            let file = self.d.file(name, bytes); let room = room(m.work, m.dpi, false); self.reader = None;
            match decode::format(&file) {
                Some(decode::Format::Pdf) => { let r = decode::Reader::open(&file, &|| false).unwrap(); let p = Pages::new(r.sizes().to_vec(), channel().0); self.reader = Some(r); Content::Pdf(p) }
                Some(decode::Format::Picture) => { let i = decode::decode(&file, room, &|| false).unwrap(); Content::Picture { image: i.image, full: i.full, drawing: i.drawing } }
                None => Content::Text(text::read(&std::fs::read(&file).unwrap(), false, |_| String::new()).unwrap()),
            }
        }
        /// Draws the window as it looks when everything has arrived.
        fn open(&mut self, name: &str, c: Content, m: Monitor, dark: bool, offset: i32) {
            self.v.dark = dark; self.v.title = name.into(); self.v.on_info = false; self.v.facts = Facts { name: name.into(), kind: Some("Document".into()), size: Some("2.4 MB".into()), modified: Some("Monday, 4 January 2027, 9:12".into()) };
            give(self.v, c, m); self.v.offset = offset.min(self.v.last()); self.pages(); self.v.render();
        }
        fn pages(&mut self) { let (offset, h) = (self.v.offset, self.v.parts().body.height()); if let (Content::Pdf(p), Some(r)) = (&mut self.v.content, &mut self.reader) { for w in p.wanted(offset, h) { p.put(w.page, r.page(w.page, w.w, w.h, &|| false).ok(), offset, h) } } }
    }
    /// The window on a grey desktop, with round corners, which otherwise Windows makes. `panel`: the pointer rests on the icon.
    fn save(dir: &Path, name: &str, s: &Surface, dpi: u32, panel: Option<Surface>) {
        let ((w, h), free) = (s.size(), px(24, dpi)); let mut to = Surface::new(w + 2 * free, h + 2 * free).unwrap(); to.fill(rect(0, 0, w + 2 * free, h + 2 * free), Color(0xFF6B_7C8C));
        let at = rect(free, free, free + w, free + h); to.image(&as_image(s), at); to.round_off(at, px(8, dpi), Color(0xFF6B_7C8C));
        if let Some(p) = panel { let icon = parts((w, h), dpi, false, true).info; let icon = rect(icon.left + free, icon.top + free, icon.right + free, icon.bottom + free); to.image(&as_image(&p), info::beside(icon, p.size(), rect(0, 0, w + 2 * free, h + 2 * free), dpi)) }
        let rgb = |r: Rect| -> Vec<u8> { let (w, p) = (to.size().0 as usize, to.pixels()); (r.top as usize..r.bottom as usize).flat_map(|y| (r.left as usize..r.right as usize).flat_map(move |x| { let i = (y * w + x) * 4; [p[i + 2], p[i + 1], p[i]] })).collect() };
        let (w, h) = to.size(); store(dir.join(format!("{name}.png")).to_str().unwrap(), &(w as u32, h as u32, rgb(rect(0, 0, w, h))));
        // The corners in their real size.
        let (cw, ch) = (900.min(w), 500.min(h)); for (corner, r) in [("top left", rect(0, 0, cw, ch)), ("top right", rect(w - cw, 0, w, ch)), ("bottom right", rect(w - cw, h - ch, w, h))] { store(dir.join(format!("detail/{name} {corner}.png")).to_str().unwrap(), &(cw as u32, ch as u32, rgb(r))) }
    }
    #[test] #[ignore = "writes pictures into the folder MBW_PICTURES"] fn pictures_of_whole_windows() {
        let dir = PathBuf::from(std::env::var("MBW_PICTURES").unwrap());
        with_view("MacButWindows.ql.pictures", move |v| {
            let mut s = Sampler { v, d: samples::Folder::new("ql whole"), reader: None }; let long: Vec<_> = (0..12).map(page_of_text).collect(); let (picture, small) = (photo(4000, 3000), screenshot());
            let csv: String = (0..400).map(|i| format!("{},2027-01-{:02},Marlene,Vandenberg,Long Mill Road {i},{},Springfield,+49 30 {:07},{}.40,EUR,DE{:020},\"paid by transfer\"\n", 1000 + i, i % 28 + 1, 10_000 + 7 * i, 7919 * i, 13 * i, 1_000_003 * i)).collect();
            const LONG: &str = "Minutes of the meeting about the second draft of the budget for the coming year, with all remarks and corrections (final version, really).pdf";
            // Kind, file, content, name in the title, and how far it is scrolled, in thousandths.
            let special = [("double pages", "h.pdf", samples::pdf_of(&mixed_pages(), false), LONG, 310), ("table", "h.pdf", samples::pdf_of(&mixed_pages(), false), "Accounts.pdf", 640), ("web page", "i.bmp", web_page(), "The Old Mill.png", 0), ("dark drawing", "j.svg", drawing("#222").into_bytes(), "Members.svg", 0), ("light drawing", "j.svg", drawing("#fff").into_bytes(), "Members, for slides.svg", 0), ("csv", "k.csv", csv.into_bytes(), "Payments.csv", 0)];
            for (m, dark) in [(MAIN, false), (MAIN, true), (SECOND, false), (SECOND, true)] {
                let dpi = m.dpi; let of = |n: &str| format!("{n} {dpi} {}", if dark { "dark" } else { "light" });
                let c = s.content("a.bmp", &picture, m); s.open("Holiday in Lisbon.jpg", c, m, dark, 0); save(&dir, &of("photo"), s.v.drawn.as_ref().unwrap(), dpi, None);
                s.v.on_info = true; s.v.render(); let panel = info::draw(&s.v.facts.name, &info::lines(&s.v.facts, s.v.own_lines()), dpi, dark); save(&dir, &of("photo with panel"), s.v.drawn.as_ref().unwrap(), dpi, panel);
                let c = s.content("b.bmp", &small, m); s.open("Screenshot 2027-01-04 at 9.12.40.png", c, m, dark, 0); save(&dir, &of("screenshot"), s.v.drawn.as_ref().unwrap(), dpi, None);
                let c = s.content("c.pdf", samples::pdf_of(&long[..1], false), m); s.open("Annual report.pdf", c, m, dark, 0); save(&dir, &of("a4"), s.v.drawn.as_ref().unwrap(), dpi, None);
                let c = s.content("d.pdf", samples::pdf_of(&(0..5).map(slide).collect::<Vec<_>>(), false), m); s.open("General meeting.pdf", c, m, dark, 0); save(&dir, &of("slides"), s.v.drawn.as_ref().unwrap(), dpi, None);
                let c = s.content("e.pdf", samples::pdf_of(&long, false), m); s.open("Annual report, all parts, corrected.pdf", c, m, dark, 0); let Content::Pdf(p) = &s.v.content else { panic!() }; s.v.offset = p.spot(4).0 - 500; s.pages(); s.v.on_info = true; s.v.render();
                let panel = info::draw(&s.v.facts.name, &info::lines(&s.v.facts, s.v.own_lines()), dpi, dark); save(&dir, &of("between two pages"), s.v.drawn.as_ref().unwrap(), dpi, panel);
                let c = s.content("f.txt", format!("Minutes\n=======\n\n{}", [PROSE, PROSE].concat().repeat(3).replace("Since", "\n\nSince")), m); s.open("Minutes.txt", c, m, dark, 0); save(&dir, &of("text"), s.v.drawn.as_ref().unwrap(), dpi, None);
                let c = s.content("g.rs", include_str!("pages.rs"), m); s.open("pages.rs", c, m, dark, 700); save(&dir, &of("code"), s.v.drawn.as_ref().unwrap(), dpi, None);
                for (kind, file, bytes, title, part) in &special {
                    let c = s.content(file, bytes, m); s.open(title, c, m, dark, 0); s.v.offset = (s.v.last() as i64 * part / 1000) as i32; s.pages(); s.v.on_info = true; s.v.behind = if let Content::Picture { image, .. } = &s.v.content { behind(image) } else { None }; s.v.render();
                    let panel = info::draw(title, &info::lines(&s.v.facts, s.v.own_lines()), dpi, dark); save(&dir, &of(kind), s.v.drawn.as_ref().unwrap(), dpi, panel.filter(|_| *kind != "light drawing")); s.v.behind = None;
                }
                s.open("Holiday in Porto.heic", Content::Loading, m, dark, 0); save(&dir, &of("loading"), s.v.drawn.as_ref().unwrap(), dpi, None);
                let icon = select::kind("a folder", true).0; s.open("Holiday", Content::Card { icon, lines: ["Holiday", "File folder", "214 items, 1.2 GB", "Monday, 4 January 2027, 9:12"].map(String::from).to_vec() }, m, dark, 0); save(&dir, &of("folder"), s.v.drawn.as_ref().unwrap(), dpi, None);
                // The film itself is a window of its own. A picture stands for it.
                let room = room(m.work, dpi, true); let body = fit((px(1920, dpi), px(1080, dpi)), (room.w, room.h)); let more = around(dpi, true, true); let size = (body.0 + more.0, body.1 + more.1); let progress = Some(Progress { at: 72.0, length: 225.0, paused: false });
                let scene = Scene { title: "Birthday.mp4", content: &Content::Media, rows: &[], offset: 0, behind: None, limits: Room::default(), progress, dpi, dark, on_info: false, rough: false }; let mut film = scene.draw(size, None).unwrap(); film.image(&checks(1920, 1080), parts(size, dpi, true, true).body); save(&dir, &of("film"), &film, dpi, None);
            }
        })
    }
    /// The biggest window that contents get, on the second monitor. Only a release build says something.
    #[test] #[ignore = "measures; needs --release and a quiet PC"] fn speed() {
        with_view("MacButWindows.ql.speed", |v| {
            let mut s = Sampler { v, d: samples::Folder::new("ql speed"), reader: None }; let size = (3376 + 2 * 9, 1899 + 54 + 9); let times = |what: &str, n: usize, f: &mut dyn FnMut(usize)| { let mut all: Vec<f64> = (0..n).map(|i| { let t = Instant::now(); f(i); t.elapsed().as_secs_f64() * 1000.0 }).collect(); all.sort_by(f64::total_cmp); println!("{what:32} middle {:6.1} ms, worst {:6.1} ms", all[n / 2], all[n - 1]) };
            let prose = (0..10_000).map(|i| format!("{i:4} {}\n", &PROSE[..(i * 37) % 390])).collect::<String>();
            for (what, bytes, name) in [("photo", photo(6000, 3375), "a.bmp"), ("web page", web_page(), "e.bmp"), ("slides", samples::pdf_of(&(0..9).map(slide).collect::<Vec<_>>(), false), "b.pdf"), ("text", prose.into_bytes(), "c.txt"), ("source text", include_str!("view.rs").repeat(3).into_bytes(), "d.rs")] {
                let c = s.content(name, &bytes, SECOND); (s.v.dpi, s.v.size) = (SECOND.dpi, Some(size)); s.open(name, c, SECOND, false, 0); let at = s.v.at; assert_eq!((at.width(), at.height()), size); pump::show_on_top(s.v.w, at); println!("{} rows, {} px", s.v.rows.len(), s.v.height());
                // Three steps by wheel do not need another page yet.
                times(&format!("{what}: scroll"), 30, &mut |i| { s.v.offset = (i as i32 % 3) * px(STEP, 144); s.v.redraw() });
                let place = s.v.place(); s.v.drag = Some(Drag::Window { zone: Zone::Edge(1, 1), from: Point::default(), rect: at, place });
                times(&format!("{what}: edge"), 30, &mut |i| { let by = 7 * (i as i32 % 15 + 1); s.v.at = rect(at.left, at.top, at.right - by, at.bottom - by); s.v.size = Some((s.v.at.width(), s.v.at.height())); s.v.lay_out(place); s.v.render(); pump::show_on_top(s.v.w, s.v.at); s.v.present() }); s.v.drag = None; s.v.size = None;
            }
        })
    }
}
