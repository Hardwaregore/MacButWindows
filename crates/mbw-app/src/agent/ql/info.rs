//! The file's facts, and the small panel that shows them below the info icon.
use super::view::px;
use mbw_core::geom::{Point, Rect};
use mbw_win::gdi::{Align, Color, Font, Surface};
use mbw_win::{Win, pump};
use windows::Win32::UI::WindowsAndMessaging::*;

/// All are text already, made by a worker. None: not known yet.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Facts { pub name: String, pub kind: Option<String>, pub size: Option<String>, pub modified: Option<String> }
/// A label and its value.
pub type Line = (&'static str, String);

/// What stands below the name. `own`: what only this kind of content has. It stands between size and date.
pub fn lines(facts: &Facts, own: Vec<Line>) -> Vec<Line> {
    let known = |label, value: &Option<String>| value.clone().map(|v| (label, v));
    let first = [known("Kind", &facts.kind), known("Size", &facts.size)].into_iter().flatten();
    first.chain(own).chain(known("Modified", &facts.modified)).filter(|(_, value)| !value.is_empty()).collect()
}

/// Click-through and never focused. It is a window of its own because a film covers all that is drawn in the preview, and a small preview would cut it off.
/// Unlike the brightness indicator it may be in screenshots, as the preview is.
pub struct Info { pub w: Win, pub visible: bool }
impl Info {
    pub fn new() -> windows::core::Result<Info> {
        let w = pump::window(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, WS_POPUP, "File information")?;
        Ok(Info { w, visible: false })
    }
    /// `icon` and `work` are places on the screen. If the panel is open, it gets the new facts and the new place, and comes above the preview again.
    pub fn show(&mut self, name: &str, lines: &[Line], icon: Rect, work: Rect, dpi: u32, dark: bool) {
        let shown = draw(name, lines, dpi, dark).and_then(|s| { let r = beside(icon, s.size(), work, dpi); s.present_layered(self.w, Point { x: r.left, y: r.top }).then_some(r) });
        let Some(r) = shown else { return self.hide() }; // rather nothing than the facts of another file
        pump::show_on_top(self.w, r);
        self.visible = true;
    }
    pub fn hide(&mut self) {
        pump::hide(self.w);
        self.visible = false;
    }
}
impl Drop for Info { fn drop(&mut self) { pump::destroy(self.w) } }

/// Below the icon, or above it if there is no room. The right edges match, but the work area counts more.
pub(super) fn beside(icon: Rect, (w, h): (i32, i32), work: Rect, dpi: u32) -> Rect {
    let gap = px(6, dpi);
    let top = if icon.bottom + gap + h <= work.bottom { icon.bottom + gap } else { icon.top - gap - h };
    let (left, top) = ((icon.right - w).min(work.right - w).max(work.left), top.min(work.bottom - h).max(work.top));
    Rect { left, top, right: left + w, bottom: top + h }
}

pub(super) fn draw(name: &str, lines: &[Line], dpi: u32, dark: bool) -> Option<Surface> {
    let px = |n| px(n, dpi);
    let [panel, border, ink, soft] = if dark { [0xFF2C_2C2C, 0xFF45_4545, 0xFFFF_FFFF, 0xB3FF_FFFF] } else { [0xFFF9_F9F9, 0xFFCF_CFCF, 0xE400_0000, 0x9900_0000] }.map(Color);
    let (bold, plain) = (Font::new("Segoe UI", px(13), 600), Font::new("Segoe UI", px(13), 400));
    let (side, above, row, below_name) = (px(14), px(12), px(22), px(4));

    // The width of a text does not depend on the surface it is measured with.
    let mut any = Surface::new(1, 1)?;
    let mut width = |s: &str, f: &Font| any.text(Rect { left: 0, top: 0, right: px(1000), bottom: row }, s, f, ink, Align::Left);
    // The labels end where the values begin. The widest one begins where the name does.
    let labels = side + lines.iter().map(|(label, _)| width(label, &plain)).max().unwrap_or(0);
    let values = labels + px(10);
    let title = side + width(name, &bold) - values; // it stands above both columns
    let need = lines.iter().fold(title, |need, (_, value)| need.max(width(value, &plain))) + 2; // the edge of a letter can be a little outside
    let right = values + need.clamp(px(120), px(280));
    // The title of the window may be cut, so the whole name should be readable here. What does not fit into three rows ends with an ellipsis.
    let (mut names, mut rest) = (vec![], name);
    while names.len() < 2 && width(rest, &bold) > right - side {
        let ends: Vec<usize> = rest.char_indices().map(|(i, _)| i).skip(1).collect();
        let Some(&end) = ends.get(ends.partition_point(|i| width(&rest[..*i], &bold) <= right - side).saturating_sub(1)) else { break };
        // After a space, if there is one not too far back.
        let (first, more) = rest.split_at(rest[..end].rfind(' ').map(|i| i + 1).filter(|i| *i > end / 2).unwrap_or(end));
        names.push(first);
        rest = more;
    }
    names.push(rest);
    let below = above + row * names.len() as i32;

    let (w, h) = (right + side, below + above + if lines.is_empty() { 0 } else { below_name + row * lines.len() as i32 });
    let mut s = Surface::new(w, h)?;
    s.round_rect(Rect { left: 0, top: 0, right: w, bottom: h }, px(8), border);
    s.round_rect(Rect { left: 1, top: 1, right: w - 1, bottom: h - 1 }, px(8) - 1, panel);
    for (top, part) in (above..).step_by(row as usize).zip(names) { s.text(Rect { left: side, top, right, bottom: top + row }, part, &bold, ink, Align::Left); }
    for (top, (label, value)) in (below + below_name..).step_by(row as usize).zip(lines) {
        s.text(Rect { left: side, top, right: labels, bottom: top + row }, label, &plain, soft, Align::Right);
        s.text(Rect { left: values, top, right, bottom: top + row }, value, &plain, ink, Align::Left);
    }
    Some(s)
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use mbw_win::gdi::Image;
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};
    use windows::core::{PCWSTR, w};

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect { Rect { left, top, right, bottom } }
    fn facts() -> Facts { Facts { name: "a.jpg".into(), kind: Some("JPG File".into()), size: Some("2.4 MB".into()), modified: Some("Monday, 4 January 2027, 9:12".into()) } }
    fn labels(lines: &[Line]) -> Vec<&str> { lines.iter().map(|l| l.0).collect() }

    #[test] fn every_content_has_its_lines_and_unknown_ones_are_left_out() {
        let own = |l: &[(&'static str, &str)]| -> Vec<Line> { l.iter().map(|(a, b)| (*a, b.to_string())).collect() };
        for (own_lines, want) in [
            (own(&[("Dimensions", "4000 \u{D7} 3000")]), &["Kind", "Size", "Dimensions", "Modified"][..]), (own(&[("Page", "3 of 12")]), &["Kind", "Size", "Page", "Modified"]), (own(&[("Lines", "1204")]), &["Kind", "Size", "Lines", "Modified"]),
            (own(&[("Dimensions", "1920 \u{D7} 1080"), ("Length", "1:15")]), &["Kind", "Size", "Dimensions", "Length", "Modified"]), (own(&[]), &["Kind", "Size", "Modified"]), (own(&[("Length", "")]), &["Kind", "Size", "Modified"]),
        ] { let all = lines(&facts(), own_lines); assert_eq!(labels(&all), want); assert_eq!((all[0].1.as_str(), all[1].1.as_str(), all.last().unwrap().1.as_str()), ("JPG File", "2.4 MB", "Monday, 4 January 2027, 9:12")) }
        assert_eq!(labels(&lines(&Facts { kind: None, ..facts() }, vec![])), ["Size", "Modified"]); assert_eq!(labels(&lines(&Facts { kind: Some("".into()), modified: None, ..facts() }, own(&[("Page", "1 of 2")]))), ["Size", "Page"]);
        assert_eq!(lines(&Facts { name: "a".into(), ..Default::default() }, vec![]), []);
    }
    #[test] fn the_panel_stays_beside_the_icon_and_inside_the_work_area() {
        let (work, size) = (rect(0, 0, 1000, 800), (300, 150));
        for (what, icon, want) in [
            ("in the middle", rect(500, 100, 532, 132), rect(232, 138, 532, 288)), ("left edge", rect(10, 100, 42, 132), rect(0, 138, 300, 288)), ("half outside on the right", rect(985, 100, 1017, 132), rect(700, 138, 1000, 288)),
            ("just enough room below", rect(500, 612, 532, 644), rect(232, 650, 532, 800)), ("above the icon", rect(500, 613, 532, 645), rect(232, 457, 532, 607)),
            ("lower edge", rect(500, 790, 532, 822), rect(232, 634, 532, 784)), ("under the taskbar", rect(500, 900, 532, 932), rect(232, 650, 532, 800)), ("above the screen", rect(500, -90, 532, -58), rect(232, 0, 532, 150)),
        ] { assert_eq!(beside(icon, size, work, 96), want, "{what}") }
        // On a monitor to the left of the main one, and at 150 %.
        let left = rect(-3840, -325, 0, 1763); assert_eq!(beside(rect(-3830, -300, -3782, -252), size, left, 144), rect(-3840, -243, -3540, -93)); assert_eq!(beside(rect(-40, 1700, 8, 1748), size, left, 144), rect(-300, 1541, 0, 1691));
        // Too little room everywhere: the start of the facts can be read.
        assert_eq!(beside(rect(50, 40, 82, 72), size, rect(0, 0, 200, 100), 96), rect(0, 0, 300, 150));
    }

    fn at(s: &Surface, x: i32, y: i32) -> [u8; 4] { let i = ((y * s.size().0 + x) * 4) as usize; s.pixels()[i..i + 4].try_into().unwrap() }
    /// The first and the last column of `area` with writing in it.
    fn ink(s: &Surface, area: Rect) -> Option<(i32, i32)> {
        let paper = at(s, s.size().0 / 2, 3); let written = |x: &i32| (area.top..area.bottom).any(|y| at(s, *x, y).iter().zip(paper).any(|(a, b)| a.abs_diff(b) > 40));
        Some(((area.left..area.right).find(written)?, (area.left..area.right).rfind(written)?))
    }
    #[test] fn the_columns_are_aligned_and_the_margins_are_free() {
        for own in [&["Dimensions", "Length"][..], &["Page"], &[]] { for dpi in [96, 120, 144, 192] { for dark in [false, true] {
            let all = lines(&facts(), own.iter().map(|l| (*l, "4000 \u{D7} 3000".into())).collect()); let px = |n| px(n, dpi);
            let s = draw("Holiday.jpg", &all, dpi, dark).unwrap(); let (w, h) = s.size(); assert_eq!(h, 2 * px(12) + px(22) + px(4) + all.len() as i32 * px(22));
            for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] { assert_eq!(at(&s, x, y), [0; 4]) } for (x, y) in [(w / 2, 0), (0, h / 2), (w - 1, h / 2), (w / 2, h - 1), (w / 2, h / 2)] { assert_eq!(at(&s, x, y)[3], 255) } assert_ne!(at(&s, w / 2, 0), at(&s, w / 2, 1), "no border");
            // Name and widest label begin at the left margin, the widest value ends at the right one. There is nothing in the margins and between the columns.
            let near = |a: i32, b: i32| (a - b).abs() <= px(3); let (top, bottom) = (px(12) + px(22) + px(4), h - px(12)); let title = ink(&s, rect(2, px(12), w - 2, top)).unwrap(); assert!(near(title.0, px(14)), "{title:?}");
            let gap = (px(14)..w).find(|x| ink(&s, rect(*x, top, x + px(8), bottom)).is_none()).unwrap(); let (first, last) = (ink(&s, rect(2, top, gap, bottom)).unwrap(), ink(&s, rect(gap, top, w - 2, bottom)).unwrap());
            assert!(near(first.0, px(14)) && near(last.1, w - px(14)), "{first:?} {last:?} of {w} at {dpi}"); assert!(near(last.0 - first.1, px(10))); for r in [rect(px(8), 2, w - px(8), px(12)), rect(px(8), bottom, w - px(8), h - 2)] { assert_eq!(ink(&s, r), None) }
            for n in 0..all.len() as i32 { let row = |left, right| rect(left, top + n * px(22), right, top + (n + 1) * px(22)); assert!(near(ink(&s, row(2, gap)).unwrap().1, first.1), "label {n}"); assert!(near(ink(&s, row(gap, w - 2)).unwrap().0, last.0), "value {n}") }
        } } }
    }
    #[test] fn a_long_name_makes_the_panel_wider_and_then_taller_and_at_last_ends_with_an_ellipsis() {
        for dpi in [96, 120, 144] {
            let px = |n| px(n, dpi); let wide = |name: &str| draw(name, &[("Size", "1 byte".into())], dpi, false).unwrap();
            assert_eq!(draw("a", &[], dpi, true).unwrap().size(), (2 * px(14) + px(10) + px(120), 2 * px(12) + px(22))); assert_eq!(wide("a").size().0, wide("short.txt").size().0);
            let (some, most) = (wide(&"l".repeat(60)), wide(&"l".repeat(300))); assert!(some.size().0 > wide("a").size().0 && some.size().0 < most.size().0); assert_eq!(most.size(), wide(&"l".repeat(9000)).size());
            let two = wide(&"l".repeat(120)); assert_eq!((two.size().0, two.size().1, most.size().1), (most.size().0, some.size().1 + px(22), some.size().1 + 2 * px(22)));
            // The rows are full and end with a tall letter, only the third one ends with dots. None goes beyond its place.
            for (s, row, tall) in [(&some, 0, true), (&two, 0, true), (&most, 0, true), (&most, 1, true), (&most, 2, false)] {
                let (end, top) = (s.size().0 - px(14), px(12) + row * px(22)); let part = |from: i32, to: i32| ink(s, rect(end - px(8), top + px(from), end, top + px(to))); assert_eq!(part(4, 11).is_some(), tall, "{dpi} {row}"); assert!(part(11, 20).is_some()); assert_eq!(ink(s, rect(end, top, s.size().0 - 1, top + px(22))), None);
            }
            // Between two words, if that is possible. Then the first row is not full, and nothing is lost: the second one is as wide as its word.
            let (first, second) = ("Minutes of the general meeting of the ", "abcdefghijklmnopqrstuvwxyz.pdf"); let s = wide(&format!("{first}{second}")); let of = |n: i32| ink(&s, rect(2, px(12) + n * px(22), s.size().0 - 2, px(12) + (n + 1) * px(22))).unwrap(); assert_eq!(s.size().1, two.size().1);
            let alone = |name: &str| { let s = draw(name, &[], dpi, false).unwrap(); ink(&s, rect(2, px(12), s.size().0 - 2, px(34))).unwrap() }; assert_eq!((of(0), of(1)), (alone(first), alone(second)), "{dpi}");
            for odd in ["", " ", "\u{1F642}", &"\u{1F642}".repeat(300), &"\u{1F642} ".repeat(300)] { assert!(draw(odd, &[], dpi, false).is_some()) }
            let long = draw("a", &[("Size", "A very long description of a kind of file that somebody has registered".into())], dpi, true).unwrap(); assert_eq!(long.size().0, most.size().0);
        }
    }

    /// The real window, on a desktop that is never shown.
    #[test] fn the_window_never_disturbs_and_goes_with_its_owner() {
        std::thread::spawn(|| unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); SetThreadDesktop(CreateDesktopW(w!("MacButWindows.ql.info"), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap()).unwrap();
            let window = |w: Win| { let mut r = RECT::default(); GetWindowRect(w.h(), &mut r).unwrap(); rect(r.left, r.top, r.right, r.bottom) }; let visible = |w: Win| IsWindowVisible(w.h()).as_bool();
            // Windows puts helpers of its own between them.
            let is_above = |a: Win, b: Win| { let mut h = a.h(); while let Ok(next) = GetWindow(h, GW_HWNDNEXT) { if next == b.h() { return true } h = next } false };
            let below = pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "below").unwrap();
            let mut info = Info::new().unwrap(); let w = info.w; assert!(!info.visible && !visible(w));
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(w.h(), GWL_EXSTYLE) as u32); assert!(ex.contains(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST), "{ex:?}");
            let all = lines(&facts(), vec![]);
            for m in mbw_win::monitors::all() {
                pump::show_on_top(below, m.rect); let _ = SetActiveWindow(below.h()); assert_eq!(GetActiveWindow(), below.h()); let front = GetForegroundWindow();
                for icon in [(m.work.left, m.work.top), (m.work.right, m.work.top), (m.work.left, m.work.bottom), (m.work.right, m.work.bottom), (m.work.left + m.work.width() / 2, m.work.top + 99)] {
                    let icon = rect(icon.0 - 20, icon.1 - 20, icon.0 + 20, icon.1 + 20); info.show("Holiday.jpg", &all, icon, m.work, m.dpi, true); let r = window(w); assert!(info.visible && visible(w));
                    assert_eq!(r, beside(icon, draw("Holiday.jpg", &all, m.dpi, true).unwrap().size(), m.work, m.dpi)); assert_eq!(r.intersect(&m.work), Some(r), "it leaves the work area of {m:?}");
                    assert_eq!((GetForegroundWindow(), GetActiveWindow()), (front, below.h()), "it took the focus"); assert!(is_above(w, below)); assert_eq!(WindowFromPoint(POINT { x: r.left + 20, y: r.top + 20 }), below.h(), "a click goes through");
                }
                // Other facts, another size, and above everything again.
                let before = window(w); pump::show_on_top(below, m.rect); assert!(is_above(below, w)); info.show("Holiday.jpg", &all[..1], rect(m.work.left + 500, m.work.top, m.work.left + 540, m.work.top + 40), m.work, m.dpi, false); assert!(window(w).height() < before.height()); assert!(is_above(w, below));
                info.hide(); assert!(!info.visible && !visible(w)); info.hide(); assert_eq!(GetActiveWindow(), below.h());
            }
            let mut a = 1; GetWindowDisplayAffinity(w.h(), &mut a).unwrap(); assert_eq!(a, 0, "the preview may be in screenshots, so this may too");
            drop(info); assert!(!IsWindow(Some(w.h())).as_bool());
            // Windows refuses to draw: rather no panel than old facts.
            let mut info = Info::new().unwrap(); let mut show = |name| { info.show(name, &all, rect(0, 0, 9, 9), rect(0, 0, 900, 900), 96, true); (info.visible, info.w) };
            let (visible, w) = show("a"); assert!(visible); pump::destroy(w); assert!(!show("b").0); pump::destroy(below);
        }).join().unwrap();
    }

    /// Not a check: draws the panel below the corner of a preview, for a person to look at.
    #[test] #[ignore = "writes pictures into the folder MBW_PICTURES"] fn pictures_of_the_panel() {
        let dir = std::path::PathBuf::from(std::env::var("MBW_PICTURES").unwrap());
        let sample = |name: &str, kind: &str, size: &str, own: &[(&'static str, &str)]| {
            let f = Facts { name: name.into(), kind: Some(kind.into()), size: Some(size.into()), modified: Some("Monday, 4 January 2027, 9:12".into()) };
            (f.name.clone(), lines(&f, own.iter().map(|(a, b)| (*a, b.to_string())).collect()))
        };
        let samples = [
            sample("Holiday in Lisbon.jpg", "JPG File", "2.4 MB", &[("Dimensions", "4000 \u{D7} 3000")]), sample("Invoice 2027-01.pdf", "Adobe Acrobat Document", "318 KB", &[("Page", "3 of 12")]), sample("main.rs", "RS File", "41 KB", &[("Lines", "1204")]),
            sample("Birthday.mp4", "MP4 Video File (VLC)", "1.2 GB", &[("Dimensions", "1920 \u{D7} 1080"), ("Length", "1:15")]), sample("Minutes of the general meeting of the housing cooperative, final version, corrected.pdf", "PDF Document", "1.0 MB", &[("Page", "1 of 48")]), ("Loading.heic".into(), vec![]),
        ];
        for dpi in [96, 120, 144] { for dark in [false, true] {
            let p = |n| px(n, dpi); let [frame, page, ink, field] = if dark { [0xFF2B_2B2B, 0xFF1E_1E1E, 0xFFFF_FFFF, 0x1AFF_FFFF] } else { [0xFFF3_F3F3, 0xFFFF_FFFF, 0xE600_0000, 0x1400_0000] }.map(Color);
            let mut s = Surface::new(p(880), p(690)).unwrap(); let work = rect(0, 0, p(880), p(690));
            for (i, (name, lines)) in samples.iter().enumerate() {
                let corner = Point { x: p(430) * (1 + i as i32 % 2), y: p(230) * (i as i32 / 2) }; s.fill(rect(corner.x - p(430), corner.y, corner.x, corner.y + p(222)), frame); s.fill(rect(corner.x - p(430), corner.y + p(36), corner.x - p(6), corner.y + p(216)), page);
                let icon = rect(corner.x - p(38), corner.y + p(2), corner.x - p(6), corner.y + p(34)); s.round_rect(icon, p(4), field); s.text(icon, "\u{E946}", &Font::new("Segoe Fluent Icons", p(16), 400), ink, Align::Centre);
                let panel = draw(name, lines, dpi, dark).unwrap(); let (w, h) = panel.size(); s.image(&Image { w: w as u32, h: h as u32, bgra: panel.pixels().to_vec() }, beside(icon, (w, h), work, dpi));
            }
            let (w, h) = s.size(); let rgb: Vec<u8> = s.pixels().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
            let mut e = png::Encoder::new(std::fs::File::create(dir.join(format!("info-{dpi}-{}.png", if dark { "dark" } else { "light" }))).unwrap(), w as u32, h as u32); e.set_color(png::ColorType::Rgb); e.write_header().unwrap().write_image_data(&rgb).unwrap();
        } }
    }
}
