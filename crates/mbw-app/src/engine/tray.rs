#![allow(unsafe_code)]
//! The icon next to the clock: its picture, its clicks and its menu.
use mbw_core::proto::Battery;
use mbw_win::battery::{self, Clock};
use mbw_win::{Win, gdi, log, monitors, pump, wide};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// What Windows sends when something happens to the icon.
const CLICKED: u32 = WM_APP + 1;
/// Enter or Space on the icon. The Windows metadata lacks this name.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// For one press of Enter the message can come twice.
const ONE_PRESS: Duration = Duration::from_millis(200);
/// Timer of the main window while the icon is missing. At sign-in the taskbar comes later than we do.
const RETRY: usize = 901;
const RETRY_MS: u32 = 2000;
/// One minute.
const TRIES: u32 = 30;
/// Timer for the tooltip: a battery level gets older by itself.
const AGE: usize = 902;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayEvent { /** Left click or Enter. */ Toggle, Menu { x: i32, y: i32 } }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuChoice { Toggle, FunctionKeys, Settings, Quit }

/// The icon is drawn at run time (command glyph; crossed out when off), so there are no icon files per theme and size.
pub struct Tray {
    w: Win,
    on: bool, battery: Option<Battery>,
    /// The tooltip that Windows has.
    text: String,
    /// `Shell_NotifyIconW`. The tests have their own.
    shell: Shell,
    /// The number of the message that says that there is a new taskbar.
    new_taskbar: u32,
    picture: Option<Picture>,
    is_there: bool, tries: u32,
    key_press: Option<Instant>,
}
type Shell = fn(NOTIFY_ICON_MESSAGE, &NOTIFYICONDATAW) -> bool;

impl Tray {
    /// Adds the icon, or keeps trying every 2 s for a minute if the taskbar is not there yet.
    pub fn new(w: Win, on: bool) -> Tray { Tray::with(w, on, |what, data| unsafe { Shell_NotifyIconW(what, data) }.as_bool()) }
    fn with(w: Win, on: bool, shell: Shell) -> Tray {
        let new_taskbar = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        // With administrator rights we would not get messages from Explorer, which has normal rights.
        for msg in [new_taskbar, CLICKED] { unsafe { let _ = ChangeWindowMessageFilterEx(w.h(), msg, MSGFLT_ALLOW, None); } }
        let mut tray = Tray { w, on, battery: None, text: battery::tooltip(on, None, &Clock::now()), shell, new_taskbar, picture: None, is_there: false, tries: 0, key_press: None };
        tray.start_adding();
        tray.add();
        pump::start_timer(w, AGE, 60_000);
        tray
    }
    pub fn set(&mut self, on: bool) {
        self.on = on;
        self.text = battery::tooltip(self.on, self.battery, &Clock::now());
        self.redraw();
    }
    pub fn battery(&mut self, b: Option<Battery>) {
        self.battery = b;
        self.renew_text();
    }
    fn renew_text(&mut self) {
        let text = battery::tooltip(self.on, self.battery, &Clock::now());
        if text != self.text { self.text = text; self.redraw() }
    }
    /// A message in the corner of the screen.
    pub fn notify(&self, text: &str) {
        let mut data = self.data(NIF_INFO);
        (data.szInfo, data.szInfoTitle) = (fixed(text), fixed("MacButWindows"));
        if !(self.shell)(NIM_MODIFY, &data) { log::note("tray: a message could not be shown", 0) }
    }
    /// Give it every message of the main window. Handles TaskbarCreated, theme and DPI changes itself.
    pub fn on_window(&mut self, msg: u32, wp: usize, lp: isize) -> Option<TrayEvent> {
        match msg {
            CLICKED => return self.clicked(lp as u32 & 0xFFFF, wp),
            // Explorer was restarted, or the scaling of the main monitor has changed.
            _ if msg == self.new_taskbar && msg != 0 => { self.start_adding(); self.add() }
            WM_TIMER if wp == RETRY => {
                self.tries = self.tries.saturating_sub(1);
                self.add();
                if !self.is_there && self.tries == 0 { pump::stop_timer(self.w, RETRY); log::note("tray: no taskbar takes the icon", 0) }
            }
            WM_TIMER if wp == AGE => self.renew_text(),
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DISPLAYCHANGE | WM_DPICHANGED if self.picture.as_ref().is_none_or(|p| p.look != Look::now(self.on)) => self.redraw(),
            _ => {}
        }
        None
    }
    /// `at`: where the icon is on the screen.
    fn clicked(&mut self, event: u32, at: usize) -> Option<TrayEvent> {
        match event {
            NIN_SELECT => Some(TrayEvent::Toggle),
            NIN_KEYSELECT => {
                let again = self.key_press.replace(Instant::now()).is_some_and(|t| t.elapsed() < ONE_PRESS);
                (!again).then_some(TrayEvent::Toggle)
            }
            // Left of the main monitor the numbers are negative.
            WM_CONTEXTMENU => Some(TrayEvent::Menu { x: at as i16 as i32, y: (at >> 16) as i16 as i32 }),
            _ => None,
        }
    }

    fn start_adding(&mut self) {
        (self.is_there, self.tries) = (false, TRIES);
        pump::start_timer(self.w, RETRY, RETRY_MS);
    }
    fn add(&mut self) {
        self.draw();
        let data = self.data(NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP);
        (self.shell)(NIM_DELETE, &data); // the old one may still be there
        self.is_there = (self.shell)(NIM_ADD, &data) && (self.shell)(NIM_SETVERSION, &data);
        if self.is_there { pump::stop_timer(self.w, RETRY) }
    }
    fn redraw(&mut self) {
        self.draw();
        if self.is_there && (self.shell)(NIM_MODIFY, &self.data(NIF_ICON | NIF_TIP | NIF_SHOWTIP)) { return }
        // The taskbar is gone or hangs. Each call to one that hangs takes seconds, so not again right now.
        if self.is_there || self.tries == 0 { self.start_adding() }
    }
    fn draw(&mut self) {
        let look = Look::now(self.on);
        if self.picture.as_ref().is_none_or(|p| p.look != look) { self.picture = Picture::new(look).or(self.picture.take()) }
    }
    fn data(&self, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.w.h(),
            uID: 1,
            uFlags: flags,
            uCallbackMessage: CLICKED,
            hIcon: self.picture.as_ref().map_or(HICON::default(), |p| p.icon),
            szTip: fixed(&self.text),
            Anonymous: NOTIFYICONDATAW_0 { uVersion: NOTIFYICON_VERSION_4 },
            ..Default::default()
        }
    }
}
impl Drop for Tray { fn drop(&mut self) { (self.shell)(NIM_DELETE, &self.data(NOTIFY_ICON_DATA_FLAGS(0))); } }

/// Cut to fit, with a closing zero.
fn fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut b = [0; N];
    for (to, from) in b[..N - 1].iter_mut().zip(s.encode_utf16()) { *to = from }
    b
}

// ---- The picture ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Look { on: bool, dark: bool, px: i32 }
impl Look {
    /// The taskbar has the scaling of the main monitor.
    fn now(on: bool) -> Look {
        let dpi = monitors::all().iter().find(|m| m.primary).map_or(96, |m| m.dpi);
        Look { on, dark: gdi::taskbar_is_dark(), px: (16 * dpi as i32 + 48) / 96 }
    }
}
struct Picture { icon: HICON, look: Look }
impl Picture {
    fn new(look: Look) -> Option<Picture> {
        let ink = if look.dark { 255 } else { 0 };
        let pixels: Vec<u8> = draw(look.px, look.on).into_iter().flat_map(|alpha| [ink, ink, ink, alpha]).collect();
        // One bit per pixel, rows of whole 16 bits. Windows ignores it because the pixels have their own transparency.
        let mask = vec![0u8; (look.px as usize).div_ceil(16) * 2 * look.px as usize];
        let icon = unsafe { CreateIcon(None, look.px, look.px, 1, 32, mask.as_ptr(), pixels.as_ptr()) }.ok()?;
        Some(Picture { icon, look })
    }
}
impl Drop for Picture { fn drop(&mut self) { unsafe { let _ = DestroyIcon(self.icon); } } }

/// The command glyph, one opacity per pixel. When off it is crossed out, so that the state does not depend on a colour.
fn draw(px: i32, on: bool) -> Vec<u8> {
    let size = px as f32;
    let line = (size * 0.1).round().max(1.0);
    // The four long strokes run at this distance from the middle, on whole pixels, and each corner has a loop.
    let side = (size * 0.14).round();
    let loops = (size / 2.0 - side - line / 2.0 - size * 0.03) / 2.0;
    let corner = side + loops;
    let half = |d: f32| (d + 0.5).clamp(0.0, 1.0); // how much of a pixel is covered whose middle is `d` inside the edge
    (0..px * px).map(|i| {
        let (x, y) = ((i % px) as f32 + 0.5 - size / 2.0, (i / px) as f32 + 0.5 - size / 2.0);
        // All four quarters look the same.
        let (qx, qy) = (x.abs(), y.abs());
        let in_loop = qx > corner || qy > corner;
        let from_loop = ((qx - corner).hypot(qy - corner) - loops).abs();
        let from_strokes = (qx - side).abs().min((qy - side).abs());
        let glyph = half(line / 2.0 - if in_loop { from_loop } else { from_strokes });
        if on { return (glyph * 255.0).round() as u8 }
        let from_slash = (x - y).abs() / std::f32::consts::SQRT_2;
        let width = size * 0.045;
        let slash = half(width - from_slash) * half(size * 0.66 - (x + y).abs() / std::f32::consts::SQRT_2);
        let gap = half(from_slash - width - width.max(1.2)); // at least one clear pixel, or a small icon becomes a blot
        ((glyph * gap).max(slash) * 255.0).round() as u8
    }).collect()
}

// ---- The menu ----

const ITEMS: [(MenuChoice, &str); 4] = [
    (MenuChoice::Toggle, "On"),
    (MenuChoice::FunctionKeys, "Use F1, F2, etc. as standard function keys"),
    (MenuChoice::Settings, "Settings..."),
    (MenuChoice::Quit, "Quit"),
];
/// `function_keys`: grey if None, because the switch would change nothing. `level`: a grey line about the battery.
/// Blocks in Windows' menu loop. Call it without holding a borrow of the main handler (see `pump::with`).
pub fn menu(w: Win, x: i32, y: i32, on: bool, function_keys: Option<bool>, level: Option<&str>) -> Option<MenuChoice> {
    // Without the focus a menu does not close when the user clicks somewhere else, and without the message the next one may close at once:
    // https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-trackpopupmenu
    if !cfg!(test) { unsafe { let _ = SetForegroundWindow(w.h()); } } // the tests run on a PC somebody is working on
    let choice = track(w, x, y, on, function_keys, level);
    unsafe { let _ = PostMessageW(Some(w.h()), WM_NULL, WPARAM(0), LPARAM(0)); }
    choice
}
fn track(w: Win, x: i32, y: i32, on: bool, function_keys: Option<bool>, level: Option<&str>) -> Option<MenuChoice> {
    unsafe {
        let menu = built(on, function_keys, level)?;
        // 0: closed without a choice.
        let picked = TrackPopupMenuEx(menu, (TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY).0, x, y, w.h(), None).0 as usize;
        let _ = DestroyMenu(menu);
        Some(ITEMS.get(picked.checked_sub(1)?)?.0)
    }
}
fn built(on: bool, function_keys: Option<bool>, level: Option<&str>) -> Option<HMENU> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        if let Some(text) = level {
            let _ = AppendMenuW(menu, MF_GRAYED, 0, PCWSTR(wide(text).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        for (i, (choice, text)) in ITEMS.iter().enumerate() {
            if *choice == MenuChoice::Settings { let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()); }
            let checked = match choice { MenuChoice::Toggle => Some(on), MenuChoice::FunctionKeys => function_keys, MenuChoice::Settings | MenuChoice::Quit => Some(false) };
            let _ = AppendMenuW(menu, match checked { Some(true) => MF_CHECKED, Some(false) => MF_UNCHECKED, None => MF_GRAYED }, i + 1, PCWSTR(wide(text).as_ptr()));
        }
        Some(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use windows::Win32::Graphics::Gdi::*;

    #[derive(Clone, PartialEq, Debug)]
    struct Call { what: u32, flags: u32, tip: String, info: String, icon: isize }
    thread_local! {
        static CALLS: RefCell<Vec<Call>> = const { RefCell::new(vec![]) };
        static ACCEPTS: Cell<bool> = const { Cell::new(true) };
    }
    /// Instead of the user's taskbar.
    fn pretend(what: NOTIFY_ICON_MESSAGE, d: &NOTIFYICONDATAW) -> bool {
        let text = |t: &[u16]| String::from_utf16_lossy(t.split(|c| *c == 0).next().unwrap());
        assert_eq!((d.cbSize as usize, d.uID, d.uCallbackMessage), (size_of::<NOTIFYICONDATAW>(), 1, CLICKED));
        let (tip, info) = (d.szTip, d.szInfo);
        CALLS.with_borrow_mut(|c| c.push(Call { what: what.0, flags: d.uFlags.0, tip: text(&tip), info: text(&info), icon: d.hIcon.0 as isize }));
        ACCEPTS.get()
    }
    fn calls() -> Vec<Call> { CALLS.take() }
    fn did() -> Vec<NOTIFY_ICON_MESSAGE> { calls().iter().map(|c| NOTIFY_ICON_MESSAGE(c.what)).collect() }
    /// A window that is never shown.
    fn window() -> Win { pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "tray test").unwrap() }
    const ADDED: [NOTIFY_ICON_MESSAGE; 3] = [NIM_DELETE, NIM_ADD, NIM_SETVERSION];

    #[test] fn comes_and_goes() {
        let tray = Tray::with(window(), true, pretend); let c = calls(); assert_eq!(c.iter().map(|c| NOTIFY_ICON_MESSAGE(c.what)).collect::<Vec<_>>(), ADDED);
        assert_eq!(NOTIFY_ICON_DATA_FLAGS(c[1].flags), NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP); assert!(c[1].icon != 0 && c[1].tip == "MacButWindows: on");
        drop(tray); assert_eq!(did(), [NIM_DELETE]);
    }
    #[test] fn shows_the_state() {
        let mut tray = Tray::with(window(), false, pretend); let off = calls().remove(1); assert_eq!(off.tip, "MacButWindows: off");
        tray.set(true); let c = calls(); assert_eq!((c.len(), NOTIFY_ICON_MESSAGE(c[0].what), c[0].tip.as_str()), (1, NIM_MODIFY, "MacButWindows: on")); assert_ne!(c[0].icon, off.icon);
    }
    #[test] fn the_battery_is_in_the_tooltip() {
        use mbw_core::proto::BatterySource; let now = Clock::now().now; let at = |at| Some(Battery { percent: 86, charging: None, source: BatterySource::Keyboard, at });
        let mut tray = Tray::with(window(), true, pretend); calls(); tray.battery(None); assert_eq!(did(), [], "nothing new");
        tray.battery(at(now)); assert_eq!(calls()[0].tip, "MacButWindows: on\nKeyboard battery: 86%"); tray.on_window(WM_TIMER, AGE, 0); assert_eq!(did(), []); tray.set(false); assert_eq!(calls()[0].tip, "MacButWindows: off\nKeyboard battery: 86%");
        // Nobody has read it for an hour, then for two days.
        tray.battery = at(now - 3600); tray.on_window(WM_TIMER, AGE, 0); assert!(calls()[0].tip.contains(" at ")); tray.battery = at(now - 172_800); tray.on_window(WM_TIMER, AGE, 0); assert_eq!(calls()[0].tip, "MacButWindows: off");
    }
    #[test] fn waits_for_the_taskbar() {
        ACCEPTS.set(false); let mut tray = Tray::with(window(), true, pretend); assert_eq!(did(), [NIM_DELETE, NIM_ADD]);
        tray.set(false); assert_eq!(did(), []);
        for _ in 0..3 { assert_eq!(tray.on_window(WM_TIMER, RETRY, 0), None); } assert_eq!(did().len(), 6);
        ACCEPTS.set(true); tray.on_window(WM_TIMER, RETRY, 0); let c = calls(); assert_eq!((c.len(), c[1].tip.as_str()), (3, "MacButWindows: off")); assert!(tray.is_there);
        // Never: it stops asking after a minute.
        ACCEPTS.set(false); let mut tray = Tray::with(window(), true, pretend); for _ in 0..TRIES { assert!(tray.tries > 0); tray.on_window(WM_TIMER, RETRY, 0); } assert_eq!(tray.tries, 0); calls(); tray.set(false); assert_eq!((did(), tray.tries), (vec![], TRIES), "the next change starts a new minute");
        // Until there is a new taskbar.
        ACCEPTS.set(true); calls(); tray.on_window(tray.new_taskbar, 0, 0); assert_eq!(did(), ADDED);
    }
    #[test] fn a_new_taskbar_gets_the_icon() {
        let mut tray = Tray::with(window(), true, pretend); calls(); assert!(tray.new_taskbar >= 0xC000);
        assert_eq!(tray.on_window(tray.new_taskbar, 0, 0), None); assert_eq!(did(), ADDED);
        // It has gone without a word: noticed with the next change.
        ACCEPTS.set(false); tray.set(false); assert_eq!(did(), [NIM_MODIFY]); assert!(!tray.is_there && tray.tries == TRIES);
        ACCEPTS.set(true); tray.on_window(WM_TIMER, RETRY, 0); let c = calls(); assert_eq!((c.len(), c[1].tip.as_str()), (3, "MacButWindows: off")); assert!(tray.is_there);
    }
    #[test] fn redraws_for_another_theme_or_size() {
        let mut tray = Tray::with(window(), true, pretend); calls();
        for msg in [WM_SETTINGCHANGE, WM_THEMECHANGED, WM_DISPLAYCHANGE, WM_DPICHANGED] {
            assert_eq!(tray.on_window(msg, 0, 0), None); assert_eq!(did(), [], "nothing has changed");
            let look = tray.picture.as_ref().unwrap().look; tray.picture = Picture::new(Look { dark: !look.dark, ..look }); tray.on_window(msg, 0, 0); assert_eq!(did(), [NIM_MODIFY]); assert_eq!(tray.picture.as_ref().unwrap().look, look);
        }
    }
    #[test] fn clicks() {
        let mut tray = Tray::with(window(), true, pretend);
        let at = |x: i16, y: i16| (x as u16 as usize) | (y as u16 as usize) << 16; let event = |e: u32| (1 << 16 | e) as isize; // the icon's number is in the upper half
        assert_eq!(tray.on_window(CLICKED, at(5, 6), event(NIN_SELECT)), Some(TrayEvent::Toggle)); assert_eq!(tray.on_window(CLICKED, at(5, 6), event(NIN_SELECT)), Some(TrayEvent::Toggle), "two clicks are two");
        assert_eq!(tray.on_window(CLICKED, at(-1900, 1400), event(WM_CONTEXTMENU)), Some(TrayEvent::Menu { x: -1900, y: 1400 }));
        assert_eq!(tray.on_window(CLICKED, 0, event(NIN_KEYSELECT)), Some(TrayEvent::Toggle)); assert_eq!(tray.on_window(CLICKED, 0, event(NIN_KEYSELECT)), None, "one press of Enter comes twice");
        tray.key_press = Instant::now().checked_sub(ONE_PRESS); assert_eq!(tray.on_window(CLICKED, 0, event(NIN_KEYSELECT)), Some(TrayEvent::Toggle));
        for other in [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONUP, NIN_POPUPOPEN] { assert_eq!(tray.on_window(CLICKED, 0, event(other)), None) }
        assert_eq!(tray.on_window(WM_TIMER, 1, 0), None);
    }
    #[test] fn what_the_menu_shows() {
        // Text, with a check mark, grey.
        let shows = |on, function_keys, level| unsafe {
            let menu = built(on, function_keys, level).unwrap(); let mut text = [0u16; 100];
            let list: Vec<(String, bool, bool)> = (0..GetMenuItemCount(Some(menu)) as u32).map(|i| { let n = GetMenuStringW(menu, i, Some(&mut text), MF_BYPOSITION) as usize; let is = |f: MENU_ITEM_FLAGS| GetMenuState(menu, i, MF_BYPOSITION) & f.0 != 0; (String::from_utf16_lossy(&text[..n]), is(MF_CHECKED), is(MF_GRAYED)) }).collect();
            DestroyMenu(menu).unwrap(); list
        };
        let keys = |list: &[(String, bool, bool)]| { let (text, checked, grey) = &list[1]; assert_eq!(text, "Use F1, F2, etc. as standard function keys"); (*checked, *grey) };
        let all = shows(true, Some(false), None); assert_eq!(all.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["On", ITEMS[1].1, "", "Settings...", "Quit"]); assert_eq!((all[0].1, keys(&all)), (true, (false, false)));
        assert_eq!((shows(false, Some(true), None)[0].1, keys(&shows(false, Some(true), None))), (false, (true, false)));
        let none = shows(true, None, None); assert_eq!(keys(&none), (false, true)); assert!(none.iter().enumerate().all(|(i, l)| i == 1 || !l.2 || l.0.is_empty()), "everything else can be clicked: {none:?}");
        let level = shows(true, None, Some("Keyboard battery: 86%")); assert_eq!((&level[0].0[..], level[0].2, &level[1].0[..]), ("Keyboard battery: 86%", true, "")); assert_eq!(level[2..], none);
    }
    #[test] fn messages_fit() {
        let tray = Tray::with(window(), true, pretend); calls(); tray.notify("Could not lock the PC"); let c = calls(); assert_eq!((NOTIFY_ICON_DATA_FLAGS(c[0].flags), c[0].info.as_str()), (NIF_INFO, "Could not lock the PC"));
        tray.notify(&"x".repeat(999)); assert_eq!(calls()[0].info.len(), 255);
        assert_eq!(fixed::<4>("abcdef"), [97, 98, 99, 0]); assert_eq!(fixed::<4>("a"), [97, 0, 0, 0]);
    }
    #[test] fn the_glyph_is_whole_at_every_size() {
        for px in 16..=64 {
            let (on, off) = (draw(px, true), draw(px, false)); let at = |g: &[u8], x: i32, y: i32| g[(y * px + x) as usize];
            for y in 0..px { for x in 0..px { for (x2, y2) in [(px - 1 - x, y), (x, px - 1 - y), (y, x)] { assert_eq!(at(&on, x, y), at(&on, x2, y2), "{px}: not the same on all sides") } } }
            assert!((0..px).all(|i| at(&on, i, 0) < 255 || px < 20), "{px}: cut off"); assert_eq!(at(&on, 0, 0), 0);
            assert!(on.iter().filter(|a| **a > 200).count() as i32 > px * px / 6, "{px}: too faint"); assert!(at(&on, px / 2, px / 2) < 128, "{px}: the middle is open");
            // Crossed out: a line from corner to corner, and a gap beside it.
            assert!((2..px - 2).all(|i| at(&off, i, i) > 200), "{px}: no line"); let differ = on.iter().zip(&off).filter(|(a, b)| a.abs_diff(**b) > 128).count() as i32; assert!(differ > px, "{px}: {differ} pixels differ");
        }
    }
    /// If Windows did not take our transparency, the icon would be a black or white square.
    #[test] fn windows_draws_it_with_soft_edges() {
        for (dark, ink, under) in [(true, 255u8, 0x20u8), (false, 0, 0xF0)] { for px in [16, 20, 24, 32] { unsafe {
            let picture = Picture::new(Look { on: true, dark, px }).unwrap();
            let (dc, mut bits) = (CreateCompatibleDC(None), std::ptr::null_mut());
            let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: px, biHeight: -px, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap(); let old = SelectObject(dc, bitmap.into());
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), (px * px) as usize); pixels.fill([under, under, under, 255]);
            DrawIconEx(dc, 0, 0, picture.icon, px, px, 0, None, DI_NORMAL).unwrap(); let _ = GdiFlush();
            for (p, alpha) in pixels.iter().zip(draw(px, true)) { let want = (ink as i32 * alpha as i32 + under as i32 * (255 - alpha as i32)) / 255; assert!((p[0] as i32 - want).abs() <= 2 && p[0] == p[1] && p[1] == p[2], "{px}: {p:?} instead of {want}") }
            SelectObject(dc, old); let _ = DeleteObject(bitmap.into()); let _ = DeleteDC(dc);
        } } }
    }
}
