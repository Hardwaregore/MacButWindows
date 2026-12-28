//! Pictures of the monitors and of single windows.
#![allow(unsafe_code)]
use super::Picture;
use mbw_core::context::Name;
use mbw_core::geom::{Point, Rect};
use mbw_win::gdi::{Image, Surface};
use mbw_win::monitors::{self, Monitor};
use mbw_win::{Win, log};
use std::sync::{Once, mpsc};
use std::time::Duration;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem};
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Win32::Foundation::{E_FAIL, HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, Ref, factory};

pub struct Frozen { pub monitor: Monitor, pub screen: Surface }
/// All monitors, the one under the pointer first. Empty if Windows refuses one of them: half a screenshot must not pass for a whole one.
pub fn freeze() -> Vec<Frozen> {
    let first = monitors::under_pointer().handle;
    let mut all = monitors::all();
    all.sort_by_key(|m| m.handle != first);
    all.into_iter().map(freeze_one).collect::<Option<_>>().unwrap_or_default()
}
pub fn freeze_one(monitor: Monitor) -> Option<Frozen> {
    let mut screen = Surface::new(monitor.rect.width(), monitor.rect.height())?;
    screen.grab_screen(monitor.rect).then_some(Frozen { monitor, screen })
}

/// `frame` is what the user sees of the window, without the invisible borders that Windows adds for resizing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target { pub window: Win, pub frame: Rect }
/// Windows that can be picked, front to back. Take it together with `freeze`.
pub fn targets() -> Vec<Target> {
    unsafe extern "system" fn each(w: HWND, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(w) };
        true.into()
    }
    let mut list: Vec<HWND> = vec![];
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&raw mut list as isize)); }
    let monitors: Vec<Rect> = monitors::all().iter().map(|m| m.rect).collect();
    list.into_iter().flat_map(|w| {
        let frames = look_at(w).map(|s| frames(&s, &monitors)).unwrap_or_default();
        frames.into_iter().map(move |frame| Target { window: w.into(), frame })
    }).collect()
}
pub fn hit(targets: &[Target], p: Point) -> Option<Target> { targets.iter().find(|t| t.frame.contains(p)).copied() }

/// A window that is on the screen.
struct Seen { class: Name, frame: Rect, tool: bool }
/// None: the user cannot see it, or it lets the mouse through, or it is missing from the frozen picture.
fn look_at(w: HWND) -> Option<Seen> {
    unsafe {
        if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() || dwm::<u32>(w, DWMWA_CLOAKED).unwrap_or(0) != 0 { return None }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(w, GWL_EXSTYLE) as u32);
        let mut kept_out = 0;
        let _ = GetWindowDisplayAffinity(w, &mut kept_out);
        if ex.contains(WS_EX_TRANSPARENT) || kept_out == WDA_EXCLUDEFROMCAPTURE.0 { return None }
        Some(Seen { class: class_of(w), frame: frame_of(w)?, tool: ex.contains(WS_EX_TOOLWINDOW) })
    }
}
fn dwm<T: Default>(w: HWND, what: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut v = T::default();
    unsafe { DwmGetWindowAttribute(w, what, (&raw mut v).cast(), size_of::<T>() as u32) }.ok()?;
    Some(v)
}
fn frame_of(w: HWND) -> Option<Rect> {
    let r: RECT = dwm(w, DWMWA_EXTENDED_FRAME_BOUNDS)?;
    Some(Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom })
}
fn class_of(w: HWND) -> Name {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(w, &mut b) }.max(0) as usize;
    Name::from_utf16(&b[..n])
}
// `Name` is in lower case.
fn is_desktop(class: &Name) -> bool { matches!(class.as_str(), "progman" | "workerw") }
fn is_taskbar(class: &Name) -> bool { matches!(class.as_str(), "shell_traywnd" | "shell_secondarytraywnd") }

/// The areas in which the window can be picked. The desktop is one window behind all monitors, but the user picks one monitor of it.
/// A tool window over a whole monitor is an invisible helper such as the NVIDIA overlay. It would catch every click.
fn frames(w: &Seen, monitors: &[Rect]) -> Vec<Rect> {
    if is_desktop(&w.class) { return monitors.iter().filter_map(|m| m.intersect(&w.frame)).collect() }
    let area = |r: &Rect| r.width() as i64 * r.height() as i64;
    let covers = |m: &Rect| m.intersect(&w.frame).is_some_and(|r| area(&r) * 100 >= area(m) * 95);
    let helper = w.tool && !is_taskbar(&w.class) && monitors.iter().any(covers);
    if helper || w.frame.width() <= 0 || w.frame.height() <= 0 { vec![] } else { vec![w.frame] }
}

/// The window's own picture through Windows.Graphics.Capture. None: use `crop`.
///
/// Takes about 0.2 s [M], most of it for the graphics driver, and longer the first time. Call it from a worker.
pub fn window(t: Target) -> Option<Picture> { window_within(t, Limits { picture: Duration::from_millis(500), all: Duration::from_secs(2) }) }
/// How long Windows may take for the picture, and for everything together.
#[derive(Clone, Copy)]
struct Limits { picture: Duration, all: Duration }
fn window_within(t: Target, limits: Limits) -> Option<Picture> {
    // The taskbar and the desktop are not ordinary windows. And a window that has moved, closed or changed is best shown as the user saw it.
    let (w, class) = (t.window.h(), class_of(t.window.h()));
    if is_desktop(&class) || is_taskbar(&class) || frame_of(w) != Some(t.frame) { return None }
    // On a thread of its own, because nothing else limits how long the driver may take to start.
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("window picture".into()).spawn(move || { let _ = tx.send(own_picture(t, limits.picture)); }).ok()?;
    match rx.recv_timeout(limits.all) {
        Ok(Ok(p)) => Some(p),
        Ok(Err(e)) => { log::note("shot: no picture from the window itself, cropping", e.code().0 as i64); None }
        Err(_) => { log::note("shot: the graphics driver takes too long, cropping", 0); None }
    }
}

fn own_picture(t: Target, limit: Duration) -> windows::core::Result<Picture> {
    // COM for this thread, and never given back: the `windows` crate keeps pointers into DLLs that Windows would unload with it.
    // With `RoUninitialize` at the end here, the next picture sometimes crashed the whole agent.
    static COM: Once = Once::new();
    COM.call_once(|| unsafe { let _ = CoIncrementMTAUsage(); });
    unsafe {
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
        let (Some(device), Some(context)) = (device, context) else { return Err(E_FAIL.into()) };
        let shared: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;

        let item: GraphicsCaptureItem = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForWindow(t.window.h())?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&shared, DirectXPixelFormat::B8G8R8A8UIntNormalized, 1, item.Size()?)?;
        let (tx, rx) = mpsc::channel();
        pool.FrameArrived(&TypedEventHandler::new(move |p: Ref<Direct3D11CaptureFramePool>, _| {
            if let Some(Ok(frame)) = p.as_ref().map(|p| p.TryGetNextFrame()) { let _ = tx.send(frame); }
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsBorderRequired(false); // otherwise a yellow frame flashes around the window
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;
        let frame = rx.recv_timeout(limit);
        let _ = session.Close();
        let picture = match frame { Ok(f) => read(&device, &context, &f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?), Err(_) => Err(E_FAIL.into()) };
        let _ = pool.Close();
        let picture = picture?;
        // Windows hands out an empty picture of a window that it has not drawn yet.
        let empty = picture.image.bgra.iter().all(|b| *b == 0);
        if empty || (picture.image.w as i32, picture.image.h as i32) != (t.frame.width(), t.frame.height()) { return Err(E_FAIL.into()) }
        Ok(picture)
    }
}

/// Brings a picture from the graphics card into ordinary memory.
pub fn read(device: &ID3D11Device, context: &ID3D11DeviceContext, from: &ID3D11Texture2D) -> windows::core::Result<Picture> {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        from.GetDesc(&mut d);
        (d.Usage, d.BindFlags, d.CPUAccessFlags, d.MiscFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0);
        let mut copy = None;
        device.CreateTexture2D(&d, None, Some(&mut copy))?;
        let Some(copy) = copy else { return Err(E_FAIL.into()) };
        context.CopyResource(&copy, from);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let row = d.Width as usize * 4;
        let mut bgra = Vec::with_capacity(row * d.Height as usize);
        for y in 0..d.Height as usize { bgra.extend_from_slice(std::slice::from_raw_parts(m.pData.cast::<u8>().add(y * m.RowPitch as usize), row)) }
        context.Unmap(&copy, 0);
        let opaque = bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
        Ok(Picture { image: Image { w: d.Width, h: d.Height, bgra }, opaque })
    }
}

/// The part of `r` that is on this monitor. An empty picture if there is none.
pub fn crop(f: &Frozen, r: Rect) -> Picture {
    let monitor = f.monitor.rect;
    let Some(r) = r.intersect(&monitor) else { return Picture { image: Image::default(), opaque: true } };
    let row = f.screen.size().0 as usize * 4;
    let (left, right) = ((r.left - monitor.left) as usize * 4, (r.right - monitor.left) as usize * 4);
    let mut bgra = Vec::with_capacity((right - left) * r.height() as usize);
    for y in f.screen.pixels().chunks_exact(row).skip((r.top - monitor.top) as usize).take(r.height() as usize) { bgra.extend_from_slice(&y[left..right]) }
    Picture { image: Image { w: r.width() as u32, h: r.height() as u32, bgra }, opaque: true }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use mbw_win::pump;

    #[test] fn the_front_window_under_the_pointer_wins() {
        let t = |id, frame| Target { window: Win(id), frame };
        let all = [t(1, rect(-50, -50, 50, 50)), t(2, rect(0, 0, 100, 100)), t(3, rect(-1000, -1000, 1000, 1000))];
        let at = |x, y| hit(&all, Point { x, y }).map(|t| t.window.0);
        for (x, y, id) in [(-50, -50, Some(1)), (49, 49, Some(1)), (50, 49, Some(2)), (49, 50, Some(2)), (99, 99, Some(2)), (100, 99, Some(3)), (-51, 0, Some(3)), (999, -1000, Some(3)), (1000, 0, None), (0, 5000, None)] { assert_eq!(at(x, y), id, "{x},{y}") }
        assert_eq!(hit(&[], Point::default()), None);
    }
    #[test] fn only_real_windows_can_be_picked() {
        let (left, main) = (rect(-3840, -325, 0, 1835), rect(0, 0, 3440, 1440));
        let seen = |class: &str, frame, tool| frames(&Seen { class: Name::from_utf16(&class.encode_utf16().collect::<Vec<_>>()), frame, tool }, &[main, left]);
        let whole = |r: Rect| vec![r];
        // The NVIDIA overlay is one pixel smaller than the monitor.
        for (class, frame, tool, expected) in [
            ("CEF-OSC-WIDGET", rect(0, 0, 3439, 1440), true, vec![]),
            ("CEF-OSC-WIDGET", rect(-3840, -325, 0, 1835), true, vec![]),
            ("Overlay", rect(-3840, -325, 3440, 1835), true, vec![]),
            ("Game", rect(0, 0, 3440, 1440), false, whole(main)),
            ("Tool", rect(0, 0, 3440, 1000), true, whole(rect(0, 0, 3440, 1000))),
            ("Shell_TrayWnd", rect(0, 1380, 3440, 1440), true, whole(rect(0, 1380, 3440, 1440))),
            ("Shell_SecondaryTrayWnd", left, true, whole(left)),
            ("Progman", rect(-3840, -325, 3440, 1835), true, vec![main, left]),
            ("WorkerW", rect(0, 0, 3440, 1440), false, whole(main)),
            ("CabinetWClass", rect(-500, 100, 700, 900), false, whole(rect(-500, 100, 700, 900))),
            ("XamlExplorerHostIslandWindow_WASDK", rect(5, 5, 5, 5), false, vec![]),
        ] { assert_eq!(seen(class, frame, tool), expected, "{class} {frame:?}") }
    }
    #[test] fn a_piece_is_cut_out_exactly_also_left_of_the_main_monitor() {
        let f = pretend(rect(-300, -20, -100, 80), 96);
        let p = crop(&f, rect(-290, -10, -285, -7)); assert!(p.opaque); assert_eq!((p.image.w, p.image.h), (5, 3));
        let expected: Vec<u8> = (10..13).flat_map(|y| (10..15).flat_map(move |x| pattern(x, y).to_le_bytes())).collect(); assert_eq!(p.image.bgra, expected);
        // Whatever hangs over the edge is not there.
        let p = crop(&f, rect(-1000, 79, -298, 500)); assert_eq!((p.image.w, p.image.h), (2, 1)); assert_eq!(p.image.bgra, [pattern(0, 99), pattern(1, 99)].map(u32::to_le_bytes).concat());
        let all = crop(&f, f.monitor.rect); assert_eq!(all.image.bgra, f.screen.pixels());
        let none = crop(&f, rect(0, 0, 50, 50)); assert_eq!((none.image.w, none.image.h, none.image.bgra.len()), (0, 0, 0));
    }

    /// Reads the screen and the list of windows, and forgets both.
    #[test] fn the_whole_screen_and_its_windows() {
        physical();
        let (all, frozen) = (monitors::all(), freeze());
        if frozen.is_empty() || monitors::all() != all { return } // Windows refuses while the PC is locked, and monitors come and go when they wake up
        assert_eq!(frozen.len(), all.len());
        for m in &all { let f = frozen.iter().find(|f| f.monitor == *m).unwrap(); assert_eq!(f.screen.size(), (m.rect.width(), m.rect.height())); }
        for t in targets() { assert!(t.frame.width() > 0 && t.frame.height() > 0 && !t.window.is_none()); }
    }

    /// A window of ours beyond every monitor, where nobody sees it. It does not take the focus.
    fn far_away(ex: WINDOW_EX_STYLE) -> Win { pump::window(ex | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "MacButWindows test").unwrap() }
    fn show(w: Win, width: i32, height: i32) { unsafe { SetWindowPos(w.h(), None, -30_000, -30_000, width, height, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW) }.unwrap() }
    /// On a busy PC the usual limits would only show that it is busy.
    const PATIENT: Limits = Limits { picture: Duration::from_secs(20), all: Duration::from_secs(30) };
    /// Windows needs a moment until a new window has a picture.
    fn picture(w: Win) -> Picture { (0..20).find_map(|_| { std::thread::sleep(Duration::from_millis(50)); window_within(target(w), PATIENT) }).expect("no picture") }
    fn target(w: Win) -> Target { Target { window: w, frame: frame_of(w.h()).unwrap() } }

    /// A layered window, because Windows does not let an ordinary one draw where no monitor is.
    fn far_away_with(s: &Surface) -> Win { let w = far_away(WS_EX_LAYERED); show(w, s.size().0, s.size().1); assert!(s.present_layered(w, Point { x: -30_000, y: -30_000 })); w }

    #[test] fn a_window_gives_its_own_picture() {
        physical();
        let screen = pretend(rect(0, 0, 333, 222), 96).screen; let w = far_away_with(&screen);
        let t = target(w); assert_eq!((t.frame.width(), t.frame.height()), (333, 222));
        let p = picture(w); assert_eq!((p.image.w, p.image.h, p.opaque), (333, 222, true)); assert!(p.image.bgra == screen.pixels(), "other pixels");
        // Again and again, and two at a time: see `own_picture` about COM.
        let expected = screen.pixels(); std::thread::scope(|s| for _ in 0..2 { s.spawn(move || for _ in 0..4 { assert!(window_within(t, PATIENT).is_some_and(|p| p.image.bgra == expected)) }); });

        // It has moved since the user saw it, or it is gone: better the frozen picture.
        let patient = |t| window_within(t, PATIENT); assert!(patient(Target { frame: rect(0, 0, 333, 222), ..t }).is_none());
        unsafe { DestroyWindow(w.h()) }.unwrap(); assert!(patient(t).is_none()); assert!(patient(Target { window: Win(0), ..t }).is_none());
    }
    #[test] fn transparent_corners_stay_transparent() {
        physical();
        let mut s = Surface::new(120, 80).unwrap(); s.round_rect(rect(0, 0, 120, 80), 20, mbw_win::gdi::Color(0xFFFF_8040)); let w = far_away_with(&s);
        let p = picture(w); assert_eq!((p.image.w, p.image.h, p.opaque), (120, 80, false));
        // The colours come multiplied by their alpha, as in our own surfaces.
        for (i, (a, b)) in p.image.bgra.iter().zip(s.pixels()).enumerate() { assert!(a.abs_diff(*b) <= 1, "byte {i}: {a} {b}") }
        unsafe { DestroyWindow(w.h()) }.unwrap();
    }
    #[test] fn a_window_that_draws_nothing_does_not_hold_us_up() {
        physical();
        let w = far_away(WS_EX_TOOLWINDOW); show(w, 50, 50); let t = target(w); pump::hide(w);
        let start = std::time::Instant::now(); let _ = window(t); assert!(start.elapsed() < Duration::from_secs(3));
        unsafe { DestroyWindow(w.h()) }.unwrap();
    }
    /// Not a check. `cargo test --release -p mbw-app shot -- --ignored --nocapture`
    #[test] #[ignore] fn timings() {
        physical();
        for _ in 0..3 {
            let t = std::time::Instant::now(); let f = freeze(); let frozen = t.elapsed();
            let t = std::time::Instant::now(); let n = targets().len(); let list = t.elapsed();
            println!("freeze {} monitors {frozen:.1?}, {n} targets {list:.1?}", f.len());
            for x in &f {
                let t = std::time::Instant::now(); let p = crop(x, x.monitor.rect); let cut = t.elapsed();
                let t = std::time::Instant::now(); let n = super::super::save::encode_png(&p).len(); println!("{}x{}: crop {cut:.1?}, PNG {:.1?}, {} KB", p.image.w, p.image.h, t.elapsed(), n / 1024);
            }
        }
    }
}
