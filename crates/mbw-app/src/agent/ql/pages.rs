//! How big contents are shown, where the pages of a PDF lie, and which of them are kept.
use mbw_win::gdi::Image;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::mpsc::Sender;

/// The biggest body, in pixels. `fixed`: the user has set this size by hand.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Room { pub w: i32, pub h: i32, pub dpi: u32, pub fixed: bool }
impl Room {
    /// Pixels of the screen for one point, or for a 96th of an inch.
    fn real(self) -> f64 { f64::from(self.dpi.max(1)) / 96.0 }
}
/// Of the real size. Print of 11 points is then still larger than Windows' own writing.
const READABLE: f64 = 0.85;
/// A whole web page that was saved as one page or picture. Shown as a whole, it would be a strip that nobody can read, so it scrolls.
fn is_strip(w: f64, h: f64) -> bool { h > 2.5 * w }

/// In pixels. The window and the decoder both ask this, so they always agree. `drawing`: an SVG, sharp at every size.
/// One pixel of the picture is one point, as on a Mac: on a screen with 150 % a screenshot is not smaller than what it shows.
/// Only a strip can be taller than the room. It keeps to the limits of the decoder.
pub fn picture_size(full: (u32, u32), drawing: bool, room: Room) -> (u32, u32) {
    let (w, h) = (f64::from(full.0.max(1)), f64::from(full.1.max(1)));
    let (most_w, most_h) = (f64::from(room.w.max(1)), f64::from(room.h.max(1)));
    let fits = (most_w / w).min(most_h / h);
    let most = match (drawing, room.fixed) {
        (true, true) => f64::INFINITY,
        (true, false) => (1024.0 / w.max(h)).max(1.0) * room.real(),
        (false, true) => 4.0 * room.real(),
        (false, false) => room.real(),
    };
    let scrolls = is_strip(w, h) && fits < READABLE * room.real();
    let k = most.min(if scrolls { most_w / w } else { fits });
    // Sharp is better than a little bigger.
    let k = if !drawing && (1.0..1.1).contains(&k) { 1.0 } else { k };
    let (w, h) = ((w * k).round().clamp(1.0, most_w), (h * k).round().max(1.0));
    if scrolls { drawn_size(w as i32, h as i32) } else { (w as u32, h.min(most_h) as u32) }
}

/// Pixels per 96th of an inch, for a window that was not resized. `Pages::paper` sees to it that the width fits.
fn page_scale((w, h): (f64, f64), room: Room) -> f64 {
    let real = room.real();
    let whole = (f64::from(room.w.max(1)) / w).min(f64::from(room.h.max(1)) / h);
    if whole >= READABLE * real { return whole.min(2.0 * real) }
    // An A3 page or a poster goes a little beyond the window: scrolling is better than tiny print.
    if is_strip(w, h) { real } else { real.min(whole * 1.25) }
}
fn lengths((w, h): (f32, f32)) -> (f64, f64) { (f64::from(w.max(1.0)), f64::from(h.max(1.0))) }
fn first(sizes: &[(f32, f32)]) -> (f64, f64) { lengths(sizes.first().copied().unwrap_or_default()) }
fn pixels(length: f64) -> i32 { (length.round() as i32).max(1) }

/// The most that the decoder gives for one page.
pub const MOST_SIDE: u32 = 16_384;
pub const MOST_BYTES: usize = 96 << 20;
/// Pages in memory, if not more than this is visible.
const KEPT: usize = 128 << 20;
/// No page is shown taller. So 10,000 of them stay far below what an `i32` can hold.
const TALLEST: f64 = 100_000.0;

/// Size in which a page or a strip is drawn: the shown size, unless that is too much for the decoder.
fn drawn_size(w: i32, h: i32) -> (u32, u32) {
    let (w, h) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let k = (f64::from(MOST_SIDE) / w.max(h)).min((MOST_BYTES as f64 / (w * h * 4.0)).sqrt()).min(1.0);
    (((w * k) as u32).max(1), ((h * k) as u32).max(1))
}

/// A page, counted from 0, and the size in which it is to be drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Wanted { pub page: u32, pub w: u32, pub h: u32 }
struct Spot { top: i32, w: i32, h: i32 }
/// The pages of a PDF below each other. `offset` is the line of the document at the upper edge of the body, `h` the height of the body.
pub struct Pages {
    /// In 96ths of an inch. At most 10,000.
    sizes: Vec<(f32, f32)>,
    /// The widest paper that gets its full size, in the same measure.
    widest: f64,
    spots: Vec<Spot>,
    images: BTreeMap<u32, Image>,
    /// These could not be drawn, or not in another size. They are not asked for again.
    failed: BTreeSet<u32>,
    ask: Sender<Vec<Wanted>>,
    /// Asked for and not answered yet.
    asked: Vec<Wanted>,
}
impl Pages {
    pub fn new(sizes: Vec<(f32, f32)>, ask: Sender<Vec<Wanted>>) -> Pages {
        let first = first(&sizes);
        // Beside an upright page 1, tables that lie on their side and double pages get their full size: 17 inches wide, if page 1 is 11 high. A poster among slides does not make the slides smaller.
        let widest = sizes.iter().map(|s| lengths(*s).0).fold(first.0, f64::max).min((1.55 * first.1).max(first.0));
        Pages { sizes, widest, spots: vec![], images: BTreeMap::new(), failed: BTreeSet::new(), ask, asked: vec![] }
    }
    /// The width of the widest paper, in the scale that suits page 1. In a window that the user has resized it fills the width.
    pub fn paper(&self, room: Room) -> i32 {
        let most = room.w.max(1);
        if room.fixed { most } else { pixels(self.widest * page_scale(first(&self.sizes), room)).min(most) }
    }
    /// `paper`: the width of the widest paper. All pages have one scale, only what is wider still shrinks. Images of another size are kept until better ones come.
    pub fn layout(&mut self, paper: i32, gap: i32) {
        let paper = f64::from(paper.max(1));
        let scale = paper / self.widest;
        let mut top = 0;
        self.spots = self.sizes.iter().map(|s| {
            let (w, h) = lengths(*s);
            let k = scale.min(paper / w).min(TALLEST / h);
            let spot = Spot { top, w: pixels(w * k), h: pixels(h * k) };
            top += spot.h + gap;
            spot
        }).collect();
    }
    pub fn count(&self) -> u32 { self.sizes.len() as u32 }
    pub fn height(&self) -> i32 { self.spots.last().map_or(0, |s| s.top + s.h) }
    /// Top, width and height.
    pub fn spot(&self, page: u32) -> (i32, i32, i32) { self.spots.get(page as usize).map_or((0, 0, 0), |s| (s.top, s.w, s.h)) }
    pub fn visible(&self, offset: i32, h: i32) -> Range<u32> {
        let start = self.spots.partition_point(|s| s.top + s.h <= offset);
        let end = self.spots.partition_point(|s| s.top < offset + h);
        start as u32..end.max(start) as u32
    }
    /// None: not there yet. Some(None): this page cannot be drawn.
    pub fn image(&self, page: u32) -> Option<Option<&Image>> { self.images.get(&page).map(Some).or_else(|| self.failed.contains(&page).then_some(None)) }

    /// The last page that begins at this line or above it.
    fn at(&self, line: i32) -> u32 { self.spots.partition_point(|s| s.top <= line).saturating_sub(1) as u32 }
    /// The page in the middle of the body. At the very end it is the last one, even if that is short.
    pub fn current(&self, offset: i32, h: i32) -> u32 { if offset + h >= self.height() { self.count().saturating_sub(1) } else { self.at(offset + h / 2) } }
    /// What is at `offset`: the page, and how much of it lies above. In the gap below a page that is more than 1.
    pub fn place(&self, offset: i32) -> (u32, f64) {
        let page = self.at(offset);
        let (top, _, h) = self.spot(page);
        (page, f64::from(offset - top) / f64::from(h.max(1)))
    }
    /// Where this place is now, after another `layout`.
    pub fn offset_of(&self, (page, part): (u32, f64)) -> i32 {
        let (top, _, h) = self.spot(page);
        top + (part * f64::from(h)).round() as i32
    }

    fn drawn_size(&self, page: u32) -> (u32, u32) { let (_, w, h) = self.spot(page); drawn_size(w, h) }
    /// Visible pages from top to bottom, then one below and one above, unless they need too much memory.
    fn near(&self, offset: i32, h: i32) -> Vec<u32> {
        let bytes = |page: u32| { let (w, h) = self.drawn_size(page); w as usize * h as usize * 4 };
        let seen = self.visible(offset, h);
        let mut used: usize = seen.clone().map(bytes).sum();
        let mut near: Vec<u32> = seen.clone().collect();
        for page in [Some(seen.end), seen.start.checked_sub(1)].into_iter().flatten().filter(|p| *p < self.count()) {
            if used + bytes(page) <= KEPT { used += bytes(page); near.push(page) }
        }
        near
    }
    /// What has to be drawn, the most urgent first.
    pub fn wanted(&self, offset: i32, h: i32) -> Vec<Wanted> {
        self.near(offset, h).into_iter().filter_map(|page| {
            let (w, h) = self.drawn_size(page);
            let done = self.failed.contains(&page) || self.images.get(&page).is_some_and(|i| (i.w, i.h) == (w, h));
            (!done).then_some(Wanted { page, w, h })
        }).collect()
    }
    /// Has the worker draw what is missing. It only looks at the newest list, so every list is complete.
    pub fn request(&mut self, offset: i32, h: i32) {
        let wanted = self.wanted(offset, h);
        if wanted.is_empty() || wanted == self.asked { return }
        let _ = self.ask.send(wanted.clone()); // the worker leaves when the preview goes on to another file
        self.asked = wanted;
    }
    /// `None`: this page cannot be drawn. If there is an image of another size, it stays. What is far away is forgotten when the memory is full.
    pub fn put(&mut self, page: u32, image: Option<Image>, offset: i32, h: i32) {
        // After a change of the size the answer to an older question may still come.
        self.asked.retain(|a| a.page != page || image.as_ref().is_some_and(|i| (i.w, i.h) != (a.w, a.h)));
        if let Some(i) = image { self.images.insert(page, i); } else { self.failed.insert(page); }
        let (near, current) = (self.near(offset, h), self.current(offset, h));
        let mut used: usize = self.images.values().map(|i| i.bgra.len()).sum();
        while used > KEPT {
            // Those that would be asked for again at once have to stay.
            let far = self.images.keys().copied().filter(|p| !near.contains(p)).max_by_key(|p| p.abs_diff(current));
            // One that failed in another size may still be good in this one.
            let Some(i) = far.and_then(|p| { self.failed.remove(&p); self.images.remove(&p) }) else { break };
            used -= i.bgra.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    /// Work area and dpi: 3440 x 1440 at 125 %, 3840 x 2160 at 150 %, 1920 x 1080 at 100 and at 125 %, 3840 x 2160 at 200 %.
    const SCREENS: [(i32, i32, u32); 5] = [(3440, 1380, 120), (3840, 2088, 144), (1920, 1032, 96), (1920, 1020, 120), (3840, 2064, 192)];
    /// What a window has around its body: left and right, above and below.
    fn around(dpi: u32) -> (i32, i32) { let px = |n: i32| (n * dpi as i32 + 48) / 96; (2 * px(6), px(36) + px(6)) }
    fn room((w, h, dpi): (i32, i32, u32)) -> Room { let (x, y) = around(dpi); Room { w: w * 90 / 100 - x, h: h * 94 / 100 - y, dpi, fixed: false } }
    /// The windows for one content on all five screens.
    fn windows(body: impl Fn(Room) -> (i32, i32)) -> [(i32, i32); 5] { SCREENS.map(|s| { let ((x, y), (w, h)) = (around(s.2), body(room(s))); (w + x, h + y) }) }
    fn pages(sizes: &[(f32, f32)], paper: i32, gap: i32) -> (Pages, Receiver<Vec<Wanted>>) { let (tx, rx) = channel(); let mut p = Pages::new(sizes.to_vec(), tx); p.layout(paper, gap); (p, rx) }
    fn paper(sizes: &[(f32, f32)], room: Room) -> i32 { pages(sizes, 1, 0).0.paper(room) }
    /// In points, as PDF files give it.
    fn points(w: f32, h: f32) -> (f32, f32) { (w / 72.0 * 96.0, h / 72.0 * 96.0) }
    fn image(w: u32, h: u32) -> Option<Image> { Some(Image { w, h, bgra: vec![0; (w * h * 4) as usize] }) }
    fn numbers(wanted: &[Wanted]) -> Vec<u32> { wanted.iter().map(|w| w.page).collect() }
    /// The pages whose image is kept.
    fn kept(p: &Pages) -> Vec<u32> { p.images.keys().copied().collect() }

    #[test] fn windows_for_pictures() {
        assert_eq!(SCREENS.map(|s| { let r = room(s); (r.w, r.h) }), [(3080, 1244), (3438, 1899), (1716, 928), (1712, 905), (3432, 1856)]);
        for (full, drawing, want) in [
            ((4000, 3000), false, [(1675, 1297), (2550, 1962), (1249, 970), (1223, 958), (2499, 1940)]),
            ((3000, 4000), false, [(949, 1297), (1442, 1962), (708, 970), (695, 958), (1416, 1940)]),
            ((1920, 1080), false, [(2228, 1297), (2898, 1683), (1662, 970), (1625, 958), (3324, 1940)]),
            ((1542, 985), false, [(1944, 1284), (2331, 1541), (1465, 970), (1433, 958), (2930, 1940)]),
            ((640, 480), false, [(816, 653), (978, 783), (652, 522), (816, 653), (1304, 1044)]),
            ((100, 50), true, [(1296, 693), (1554, 831), (1036, 554), (1296, 693), (2072, 1108)]),
            ((2000, 500), true, [(2516, 678), (3018, 813), (1728, 471), (1728, 481), (3456, 942)]),
            // A phone's screen fits, a whole web page scrolls.
            ((1170, 2532), false, [(591, 1297), (896, 1962), (441, 970), (434, 958), (882, 1940)]),
            ((1280, 9000), false, [(1616, 1297), (1909, 1962), (1292, 970), (1616, 958), (1915, 1940)]),
        ] { assert_eq!(windows(|r| { let (w, h) = picture_size(full, drawing, r); (w as i32, (h as i32).min(r.h)) }), want, "{full:?}") }
        assert_eq!(picture_size((1280, 9000), false, room(SCREENS[0])), (1600, 11_250));
    }
    #[test] fn windows_for_pdf() {
        for (name, first, want) in [
            ("A4", points(595.0, 842.0), [(895, 1297), (1360, 1962), (805, 970), (815, 958), (1611, 1940)]),
            ("Letter", points(612.0, 792.0), [(977, 1297), (1485, 1961), (729, 970), (890, 958), (1458, 1940)]),
            ("A3", points(842.0, 1191.0), [(1115, 1297), (1696, 1962), (832, 970), (816, 958), (1664, 1940)]),
            ("A0", points(2384.0, 3370.0), [(1116, 1297), (1697, 1962), (833, 970), (816, 958), (1665, 1940)]),
            ("slides", (1280.0, 720.0), [(2228, 1297), (3394, 1962), (1662, 970), (1625, 958), (3324, 1940)]),
            ("business card", (85.0 / 25.4 * 96.0, 55.0 / 25.4 * 96.0), [(819, 573), (982, 687), (655, 458), (819, 573), (1309, 915)]),
            ("receipt", (80.0 / 25.4 * 96.0, 300.0 / 25.4 * 96.0), [(348, 1297), (524, 1961), (314, 970), (394, 958), (629, 1940)]),
            ("web page", (800.0, 8000.0), [(1016, 1297), (1218, 1962), (812, 970), (1016, 958), (1624, 1940)]),
            ("wide poster", (4000.0, 2600.0), [(2408, 1297), (3456, 1962), (1728, 970), (1728, 958), (3456, 1940)]),
            ("wide web page", (2000.0, 20_000.0), [(2516, 1297), (3018, 1962), (1728, 970), (1728, 958), (3456, 1940)]),
        ] { assert_eq!(windows(|r| { let w = paper(&[first], r); (w, pages(&[first], w, 0).0.height().min(r.h)) }), want, "{name}") }
        // Wider pages after an upright one have its scale, and the window has room for them.
        let (a4, wide_a4, a3) = (points(595.0, 842.0), points(842.0, 595.0), points(1191.0, 842.0));
        for (name, all, want) in [("tables on their side", &[a4, wide_a4][..], [(1244, 1244), (1899, 1899), (1123, 1123), (1131, 1131), (2245, 2245)]), ("double pages", &[a4, a3, wide_a4][..], [(1760, 1760), (2686, 2686), (1588, 1588), (1600, 1600), (3176, 3176)])] {
            assert_eq!(SCREENS.map(|s| { let w = paper(all, room(s)); let p = pages(all, w, 0).0; let one = paper(&[a4], room(s)); assert!((p.spot(0).1 - one).abs() <= 1, "{name}: page 1 is as big as without the others"); (w, p.spot(1).1) }), want, "{name}");
        }
        let (slides, poster) = ((1280.0, 720.0), (4000.0, 2600.0)); assert_eq!(paper(&[slides, poster], room(SCREENS[0])), paper(&[slides], room(SCREENS[0])), "one big page does not make the others smaller");
        // A size set by hand decides alone.
        for w in [432, 3000] { assert_eq!(paper(&[(800.0, 600.0)], Room { w, h: 900, dpi: 144, fixed: true }), w) }
        for r in [Room::default(), Room { fixed: true, ..Room::default() }] { for first in [(800.0, 600.0), (0.0, 0.0), (f32::NAN, f32::INFINITY)] { assert_eq!(paper(&[first], r), 1) } }
    }
    #[test] fn pictures_are_sharp_or_clearly_bigger() {
        let r = Room { w: 1000, h: 1000, dpi: 120, fixed: false };
        for (full, want) in [((1000, 10), (1000, 10)), ((1001, 10), (1000, 10)), ((950, 10), (950, 10)), ((910, 10), (910, 10)), ((900, 90), (1000, 100)), ((800, 80), (1000, 100)), ((700, 80), (875, 100))] { assert_eq!(picture_size(full, false, r), want, "{full:?}") }
        assert_eq!(picture_size((1000, 950), false, Room { w: 1080, h: 2000, dpi: 96, fixed: true }), (1000, 950)); assert_eq!(picture_size((1000, 500), true, Room { w: 1080, h: 2000, ..r }), (1080, 540), "a drawing is always sharp");
        // Set by hand: up to four times, a drawing without limit.
        let big = Room { fixed: true, dpi: 96, ..r }; assert_eq!(picture_size((100, 50), false, big), (400, 200)); assert_eq!(picture_size((100, 50), true, big), (1000, 500)); assert_eq!(picture_size((4000, 100), false, big), (1000, 25));
        for full in [(0, 0), (1, u32::MAX), (u32::MAX, 1), (u32::MAX, u32::MAX)] { for drawing in [false, true] { for r in [r, big, Room::default()] {
            let (w, h) = picture_size(full, drawing, r); let most = if full.1 > full.0.max(1) { MOST_SIDE } else { r.h.max(1) as u32 }; assert!((1..=r.w.max(1) as u32).contains(&w) && (1..=most).contains(&h), "{full:?} {r:?}: {w} x {h}");
        } } }
    }
    #[test] fn a_tall_strip_scrolls_unless_it_can_be_read_as_a_whole() {
        let r = Room { w: 1500, h: 1000, dpi: 96, fixed: false }; let by_hand = Room { fixed: true, ..r };
        for (full, room, want) in [
            ((400, 1000), r, (400, 1000)), ((400, 1100), r, (364, 1000)), ((400, 1176), r, (340, 1000)), ((400, 1177), r, (400, 1177)), ((800, 2000), r, (400, 1000)), ((800, 2001), r, (800, 2001)), ((3000, 9000), r, (1500, 4500)),
            // As wide as the window, but not more than four times as big.
            ((1000, 9000), by_hand, (1500, 13_500)), ((300, 2000), by_hand, (1200, 8000)), ((100, 300), by_hand, (333, 1000)), ((1280, 40_000), r, (524, MOST_SIDE)),
        ] { assert_eq!(picture_size(full, false, room), want, "{full:?}") }
        let (w, h) = picture_size((4000, 16_000), false, Room { w: 3400, ..by_hand }); assert!(w as usize * h as usize * 4 <= MOST_BYTES && w > 2500, "{w} x {h}");
    }
    #[test] fn pages_are_drawn_as_shown_or_within_the_limits() {
        for (shown, want) in [((880, 1245), (880, 1245)), ((4096, 6144), (4096, 6144)), ((20, 16_384), (20, 16_384)), ((1000, 32_768), (500, 16_384)), ((5, 100_000), (1, 16_384)), ((0, 0), (1, 1))] { assert_eq!(drawn_size(shown.0, shown.1), want, "{shown:?}") }
        for (w, h) in [(4096, 6145), (3438, 100_000), (3438, 9000), (6000, 6000), (16_384, 16_384)] {
            let d = drawn_size(w, h); assert!(d.0 <= MOST_SIDE && d.1 <= MOST_SIDE && d.0 as usize * d.1 as usize * 4 <= MOST_BYTES, "{d:?}");
            assert!((f64::from(d.0) / f64::from(d.1) * f64::from(h) / f64::from(w) - 1.0).abs() < 0.01); assert!(d.1 == MOST_SIDE || d.0 as usize * d.1 as usize * 4 > MOST_BYTES * 99 / 100, "smaller than necessary: {d:?}");
        }
    }

    const MIXED: [(f32, f32); 5] = [(100.0, 200.0), (50.0, 10.0), (100.0, 300.0), (400.0, 100.0), (100.0, 1.0)];
    #[test] fn pages_lie_below_each_other() {
        let (p, _rx) = pages(&MIXED, 620, 7);
        assert_eq!((0..6).map(|n| p.spot(n)).collect::<Vec<_>>(), [(0, 200, 400), (407, 100, 20), (434, 200, 600), (1041, 620, 155), (1203, 200, 2), (0, 0, 0)], "all have one scale, only the very wide one shrinks"); assert_eq!((p.count(), p.height()), (5, 1205));
        for h in [1, 5, 300, 2000] { for offset in 0..1205 {
            let seen: Vec<u32> = (0..5).filter(|n| { let (top, _, tall) = p.spot(*n); top < offset + h && top + tall > offset }).collect();
            assert_eq!(p.visible(offset, h).collect::<Vec<_>>(), seen, "{offset} {h}"); assert_eq!(p.offset_of(p.place(offset)), offset);
        } }
        for (offset, h, page) in [(0, 300, 0), (0, 813, 0), (0, 814, 1), (300, 300, 2), (904, 300, 3), (905, 300, 4), (0, 2000, 4)] { assert_eq!(p.current(offset, h), page, "{offset} {h}") }
        let (none, _rx) = pages(&[], 200, 7); assert_eq!((none.height(), none.visible(0, 100), none.current(0, 100), none.offset_of(none.place(50))), (0, 0..0, 0, 0)); assert!(none.wanted(0, 100).is_empty());
    }
    #[test] fn the_reading_place_stays_when_the_width_changes() {
        for part in [0.0, 0.4, 0.999] {
            let (mut p, _rx) = pages(&[points(595.0, 842.0); 40], 992, 13); let before = p.offset_of((19, part)); let place = p.place(before);
            p.layout(1200, 13); let after = p.place(p.offset_of(place)); assert_eq!((after.0, p.current(p.offset_of(place), 1)), (19, 19)); assert!((after.1 - part).abs() < 0.001, "{after:?}");
            assert!((15..=16).contains(&p.place(before).0), "without it: {:?}", p.place(before));
            p.layout(992, 13); assert_eq!(p.offset_of(after), before);
        }
    }
    #[test] fn the_biggest_document_does_not_overflow() {
        let (p, _rx) = pages(&[(1.0, 20_000.0); 10_000], 3840, 30); assert_eq!((p.spot(9_999), p.height()), ((1_000_199_970, 5, 100_000), 1_000_299_970));
        let end = p.height() - 1899; assert_eq!((p.visible(end, 1899), p.current(end, 1899), p.offset_of(p.place(end))), (9_999..10_000, 9_999, end)); assert_eq!(numbers(&p.wanted(end, 1899)), [9_999, 9_998]);
        let (p, _rx) = pages(&[(20_000.0, 1.0), (1.0, 20_000.0)], 3840, 30); assert_eq!([p.spot(0), p.spot(1)], [(0, 3840, 1), (31, 1, 3840)]);
    }

    /// 32 MB each, four of them fit into `KEPT`.
    const LONG: (f32, f32) = (1000.0, 8000.0);
    #[test] fn visible_pages_are_asked_for_first() {
        let (mut p, _rx) = pages(&[LONG; 9], 1000, 10);
        let w = |page| Wanted { page, w: 1000, h: 8000 };
        assert_eq!(p.wanted(0, 1000), [w(0), w(1)]); assert_eq!(p.wanted(p.spot(3).0, 1000), [w(3), w(4), w(2)]); assert_eq!(numbers(&p.wanted(p.spot(3).0 - 100, 1000)), [2, 3, 4, 1]); assert_eq!(numbers(&p.wanted(p.spot(8).0, 1000)), [8, 7]);
        // Below comes before above, and what does not fit is not asked for.
        assert_eq!(numbers(&p.wanted(p.spot(3).0 - 100, 8200)), [2, 3, 4, 5]); assert_eq!(numbers(&p.wanted(p.spot(3).0 - 100, 16_300)), [2, 3, 4, 5]); assert_eq!(numbers(&p.wanted(p.spot(3).0 - 100, 24_300)), [2, 3, 4, 5, 6]);
        // What is there and what cannot be drawn is not asked for again.
        let at = p.spot(3).0; p.put(3, image(1000, 8000), at, 1000); assert_eq!(numbers(&p.wanted(at, 1000)), [4, 2]); p.put(4, None, at, 1000); assert_eq!(numbers(&p.wanted(at, 1000)), [2]);
        assert!(p.image(2).is_none() && p.image(3).unwrap().is_some() && p.image(4).unwrap().is_none());
        // For another width the old image stays until the new one comes.
        p.layout(500, 10); let at = p.spot(3).0; assert_eq!(p.wanted(at, 1000), [Wanted { page: 3, w: 500, h: 4000 }, Wanted { page: 2, w: 500, h: 4000 }]); assert_eq!(p.image(3).unwrap().unwrap().w, 1000); p.put(3, image(500, 4000), at, 1000); assert_eq!(p.image(3).unwrap().unwrap().w, 500);
    }
    /// The file is gone, or the PC was too busy. What can be read stays.
    #[test] fn a_page_that_fails_in_a_new_size_keeps_its_image() {
        let (mut p, _rx) = pages(&[(100.0, 100.0); 3], 100, 10); p.put(0, image(100, 100), 0, 100); p.layout(200, 10); p.put(0, None, 0, 200);
        assert_eq!(p.image(0).flatten().map(|i| i.w), Some(100)); assert_eq!(numbers(&p.wanted(0, 200)), [1], "it is not asked for again"); p.put(1, None, 0, 200); assert!(p.image(1).unwrap().is_none());
        // Forgotten because the memory is full: it is asked for once more.
        let (mut p, _rx) = pages(&[LONG; 12], 1000, 10); p.put(0, image(1000, 8000), 0, 1000); p.put(0, None, 0, 1000); for n in 6..10 { p.put(n, image(1000, 8000), p.spot(8).0, 1000) } assert_eq!(kept(&p), [6, 7, 8, 9]); assert!(p.image(0).is_none()); assert_eq!(numbers(&p.wanted(0, 1000)), [0, 1]);
    }
    #[test] fn nothing_is_asked_for_twice() {
        let (mut p, rx) = pages(&[(100.0, 100.0); 9], 100, 10); let next = || rx.try_recv().ok().map(|w| numbers(&w));
        p.request(330, 100); assert_eq!(next(), Some(vec![3, 4, 2])); p.request(330, 100); assert_eq!(next(), None);
        p.put(3, image(100, 100), 330, 100); p.request(330, 100); assert_eq!(next(), None, "the rest is on its way"); p.put(4, None, 330, 100); p.put(2, image(100, 100), 330, 100); p.request(330, 100); assert_eq!(next(), None, "everything has come");
        // Scrolled on and back before the answer: the worker only knows the newest list.
        p.request(440, 100); assert_eq!(next(), Some(vec![5])); p.request(330, 100); assert_eq!(next(), None, "nothing is missing here"); p.request(660, 100); assert_eq!(next(), Some(vec![6, 7, 5])); p.request(440, 100); assert_eq!(next(), Some(vec![5]));
        // An answer in the old size is shown, but it is not the one that is awaited.
        p.layout(200, 10); p.request(880, 100); assert_eq!(next(), Some(vec![5, 3])); p.put(5, image(100, 100), 880, 100); p.request(880, 100); assert_eq!(next(), None); assert!(p.image(5).unwrap().is_some());
        p.put(5, image(200, 200), 880, 100); p.put(3, image(200, 200), 880, 100); p.request(880, 100); assert_eq!((next(), p.asked.len()), (None, 0));
        drop(rx); p.request(0, 100); // the worker is gone
    }
    #[test] fn far_pages_are_forgotten_and_visible_ones_never() {
        let (mut p, _rx) = pages(&[LONG; 12], 1000, 10); p.put(11, None, 0, 1000);
        for n in 0..7 { p.put(n, image(1000, 8000), p.spot(n).0, 1000) } assert_eq!(kept(&p), [3, 4, 5, 6]);
        p.put(0, image(1000, 8000), 0, 1000); assert_eq!(kept(&p), [0, 3, 4, 5]); assert!(p.image(11).unwrap().is_none(), "a page that failed is remembered");
        for n in 0..7 { p.put(n, image(1000, 8000), 0, 56_000) } assert_eq!(kept(&p), [0, 1, 2, 3, 4, 5, 6]); p.put(0, image(1000, 8000), 0, 1000); assert_eq!(kept(&p), [0, 1, 2, 3]);
    }
    #[test] fn asking_comes_to_an_end_everywhere() {
        // Pages of very different sizes, and images of an older size that take much memory.
        let sizes: Vec<_> = (0..30).map(|n| (1000.0, [8000.0, 500.0, 14_000.0, 3000.0, 20_000.0][n % 5])).collect(); let (mut p, _rx) = pages(&sizes, 1000, 10); let mut most = 0;
        for paper in [1000, 700] { p.layout(paper, 10); for step in [0, 7, 3, 11, 5, 10, 2, 9, 1, 6, 8, 4, 12] {
            let (offset, mut answers) = ((p.height() - 900) / 12 * step, 0);
            while let Some(w) = p.wanted(offset, 900).first() { p.put(w.page, image(w.w, w.h), offset, 900); answers += 1; assert!(answers <= 6, "it goes on for ever at {offset}") }
            most = most.max(p.images.values().map(|i| i.bgra.len()).sum());
        } }
        assert!(most > KEPT / 2 && most <= KEPT + 2 * MOST_BYTES, "{most}");
    }
}
