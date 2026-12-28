//! What the user sees when F1 or F2 changes the brightness: a small panel with a sun and a bar.
use mbw_core::geom::{Point, Rect};
use mbw_win::gdi::{self, Align, Color, Font, Surface};
use mbw_win::{Win, brightness::Shown, pump};
use windows::Win32::UI::WindowsAndMessaging::*;

const REFUSED: &str = "This display does not take brightness commands";
const HIDE: usize = 1;
const SHOWN_MS: u32 = 1200;

/// The brightness indicator. Click-through, never focused, left out of screenshots, hides after 1.2 s.
pub struct Osd { w: Win }
impl Osd {
    pub fn new() -> windows::core::Result<Osd> {
        let w = pump::window(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, WS_POPUP, "MacButWindows brightness")?;
        gdi::keep_out_of_screenshots(w);
        Ok(Osd { w })
    }

    pub fn show(&mut self, s: Shown) {
        let Some(picture) = draw(s.level, s.dpi, gdi::taskbar_is_dark()) else { return };
        let r = place(picture.size(), s.monitor, s.dpi);
        if !picture.present_layered(self.w, Point { x: r.left, y: r.top }) { return }
        pump::show_on_top(self.w, r);
        pump::start_timer(self.w, HIDE, SHOWN_MS); // each press starts the time over
    }

    /// True: the message was ours.
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, _lp: isize) -> bool {
        let ours = w == self.w && msg == WM_TIMER && wp == HIDE;
        if ours { pump::stop_timer(w, HIDE); pump::hide(w) }
        ours
    }
}

/// `n` is meant for 100 %.
fn scaled(n: i32, dpi: u32) -> i32 { (n * dpi as i32 + 48) / 96 }

/// Bottom centre, clear of the taskbar.
fn place((w, h): (i32, i32), monitor: Rect, dpi: u32) -> Rect {
    let left = monitor.left + (monitor.width() - w) / 2;
    let bottom = monitor.bottom - scaled(96, dpi);
    Rect { left, top: bottom - h, right: left + w, bottom }
}

fn draw(level: Option<f32>, dpi: u32, dark: bool) -> Option<Surface> {
    let px = |n| scaled(n, dpi);
    let [panel, border, ink, track] = if dark { [0xFF2C_2C2C, 0xFF45_4545, 0xFFFF_FFFF, 0x4DFF_FFFF] } else { [0xFFF9_F9F9, 0xFFCF_CFCF, 0xE400_0000, 0x4000_0000] }.map(Color);
    let font = Font::new("Segoe UI", px(14), 400);
    let (height, icon) = (px(48), px(52));
    let content = match level {
        Some(_) => px(152),
        // The width of a text does not depend on the surface it is measured with.
        None => Surface::new(1, 1)?.text(Rect { left: 0, top: 0, right: px(1000), bottom: height }, REFUSED, &font, ink, Align::Left) + 2,
    };
    let width = icon + content + px(20);

    let mut s = Surface::new(width, height)?;
    let line = px(1).max(1);
    s.round_rect(Rect { left: 0, top: 0, right: width, bottom: height }, px(8), border);
    s.round_rect(Rect { left: line, top: line, right: width - line, bottom: height - line }, px(8) - line, panel);
    s.text(Rect { left: 0, top: 0, right: icon, bottom: height }, "\u{E706}", &Font::new("Segoe Fluent Icons", px(20), 400), ink, Align::Centre);
    match level {
        Some(level) => {
            let thick = px(4);
            let top = (height - thick) / 2;
            let bar = |len| Rect { left: icon, top, right: icon + len, bottom: top + thick };
            s.round_rect(bar(content), thick / 2, track);
            let filled = (level.clamp(0.0, 1.0) * content as f32).round() as i32;
            // Any light at all shows at least as a dot.
            if filled > 0 { s.round_rect(bar(filled.max(thick)), thick / 2, ink) }
        }
        None => { s.text(Rect { left: icon, top: 0, right: icon + content, bottom: height }, REFUSED, &font, ink, Align::Left); }
    }
    Some(s)
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use mbw_win::pump::{Handler, Mailbox};
    use std::sync::mpsc;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows::core::{PCWSTR, w};

    fn px(s: &Surface, x: i32, y: i32) -> [u8; 4] { let i = ((y * s.size().0 + x) * 4) as usize; s.pixels()[i..i + 4].try_into().unwrap() }
    /// How far the bar is filled, from 0 to 1.
    fn filled(level: f32, dpi: u32, dark: bool) -> f32 {
        let s = draw(Some(level), dpi, dark).unwrap();
        let ((w, h), panel) = (s.size(), px(&s, scaled(60, dpi), scaled(12, dpi))); let track = px(&draw(Some(0.0), dpi, dark).unwrap(), w - scaled(24, dpi), h / 2); assert_ne!(track, panel);
        let row: Vec<[u8; 4]> = (scaled(54, dpi)..w - scaled(22, dpi)).map(|x| px(&s, x, h / 2)).collect();
        row.iter().filter(|p| **p != track).count() as f32 / row.len() as f32
    }

    #[test] fn the_bar_shows_the_level() {
        for dpi in [96, 120, 144, 192] { for dark in [false, true] {
            for level in [0.0, 0.25, 0.5, 0.8125, 1.0] { let f = filled(level, dpi, dark); assert!((f - level).abs() < 0.03, "{level} at {dpi}: {f}") }
            assert!((0.001..0.03).contains(&filled(0.004, dpi, dark)), "a little light is not darkness");
            assert_eq!(filled(7.0, dpi, dark), 1.0); assert_eq!(filled(f32::NAN, dpi, dark), 0.0);
        } }
    }
    #[test] fn the_panel_has_round_transparent_corners_and_the_right_size() {
        for (dpi, size) in [(96, (224, 48)), (120, (280, 60)), (144, (336, 72))] {
            let s = draw(Some(0.5), dpi, true).unwrap(); assert_eq!(s.size(), size);
            let (w, h) = size; for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] { assert_eq!(px(&s, x, y), [0; 4]) } assert_eq!(px(&s, w / 2, 0)[3], 255);
        }
    }
    #[test] fn a_monitor_that_refuses_is_explained_in_full() {
        for dpi in [96, 120, 144, 240] {
            let s = draw(None, dpi, false).unwrap(); let (w, h) = s.size(); assert!(w > scaled(330, dpi) && w < scaled(420, dpi), "{w} at {dpi}");
            // The last letters are there, not an ellipsis: ink reaches the end of the text box, with letters as tall as a "d".
            let ink = |x: i32| (scaled(4, dpi)..h - scaled(4, dpi)).filter(|&y| px(&s, x, y)[0] < 0x80).count() as i32;
            let end = w - scaled(20, dpi); assert!((end - scaled(12, dpi)..end).any(|x| ink(x) >= scaled(8, dpi)), "cut at {dpi}"); assert!((end + 1..w - scaled(3, dpi)).all(|x| ink(x) == 0));
        }
    }
    #[test] fn it_sits_at_the_bottom_centre_also_left_of_the_main_monitor() {
        let m = Rect { left: -3840, top: -325, right: 0, bottom: 1835 };
        assert_eq!(place((336, 72), m, 144), Rect { left: -2088, top: 1619, right: -1752, bottom: 1691 });
    }

    /// Runs the real window on a desktop that is never shown.
    #[test] fn the_window_shows_moves_and_hides_by_itself() {
        struct T { osd: Osd, checks: Vec<Shown>, out: mpsc::Sender<Vec<String>>, seen: Vec<String>, me: Mailbox<()>, since: std::time::Instant }
        impl T { fn look(&self) -> (bool, Rect) { let mut r = RECT::default(); unsafe { GetWindowRect(self.osd.w.h(), &mut r).unwrap(); (IsWindowVisible(self.osd.w.h()).as_bool(), Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }) } } }
        impl Handler for T {
            type Msg = ();
            fn on_msg(&mut self, _: ()) {
                let Some(s) = self.checks.pop() else { return };
                let before = unsafe { GetForegroundWindow() };
                self.osd.show(s); self.since = std::time::Instant::now();
                let (visible, r) = self.look();
                if !visible || r != place(draw(s.level, s.dpi, true).unwrap().size(), s.monitor, s.dpi) { self.seen.push(format!("{s:?}: {visible} {r:?}")) }
                if unsafe { GetForegroundWindow() } != before { self.seen.push("took the focus".into()) }
                self.me.post(());
            }
            fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
                if self.osd.on_window(w, msg, wp, lp) {
                    if self.look().0 { self.seen.push("still visible".into()) }
                    let ms = self.since.elapsed().as_millis(); if !(1100..2500).contains(&ms) { self.seen.push(format!("hid after {ms} ms")) }
                    let _ = self.out.send(std::mem::take(&mut self.seen)); pump::quit(0); return Some(0)
                }
                None
            }
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let d = CreateDesktopW(w!("MacButWindows.osd.test"), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap(); SetThreadDesktop(d).unwrap();
            let checks: Vec<Shown> = mbw_win::monitors::all().iter().flat_map(|m| [Some(0.5), None].map(|level| Shown { monitor: m.rect, dpi: m.dpi, level })).collect();
            pump::run("osd test", |_, me| {
                let osd = Osd::new().unwrap(); me.post(());
                let mut a = 0; let kept_out = GetWindowDisplayAffinity(osd.w.h(), &mut a).is_ok() && a == WDA_EXCLUDEFROMCAPTURE.0;
                T { osd, checks, out: tx, seen: if kept_out { vec![] } else { vec![format!("in screenshots: {a}")] }, me, since: std::time::Instant::now() }
            }).unwrap();
        });
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(8)).unwrap(), Vec::<String>::new());
    }
}
