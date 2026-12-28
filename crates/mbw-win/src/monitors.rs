//! Where the monitors are. Physical pixels; a monitor left of or above the main one has negative coordinates.
use crate::Win;
use mbw_core::geom::Rect;
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, MONITORINFOF_PRIMARY, SM_CXSCREEN, SM_CYSCREEN};
use windows::core::BOOL;

/// `work` is `rect` without the taskbar. `dpi` is 96 at 100 %.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Monitor { pub handle: isize, pub rect: Rect, pub work: Rect, pub dpi: u32, pub primary: bool }

/// Always asks Windows. Never keep the result across user actions.
pub fn all() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(m) };
        true.into()
    }
    let mut list: Vec<HMONITOR> = vec![];
    unsafe { let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut list as isize)); }
    list.into_iter().filter_map(describe).collect()
}

/// The main monitor if Windows does not say where the pointer is, as on the lock screen.
pub fn under_pointer() -> Monitor {
    unsafe {
        let mut p = POINT::default();
        if GetCursorPos(&mut p).is_err() { return main() }
        describe(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)).unwrap_or_else(main)
    }
}

/// The one that shows most of the window, or the nearest. The main monitor if the window is gone.
pub fn of_window(w: Win) -> Monitor {
    describe(unsafe { MonitorFromWindow(w.h(), MONITOR_DEFAULTTONEAREST) }).unwrap_or_else(main)
}

fn main() -> Monitor {
    // Without any monitor, as for a moment when the only one is unplugged, there is still a screen size. It must never be empty.
    describe(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }).unwrap_or_else(|| {
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN).max(640), GetSystemMetrics(SM_CYSCREEN).max(480)) };
        let rect = Rect { left: 0, top: 0, right: w, bottom: h };
        Monitor { handle: 0, rect, work: rect, dpi: 96, primary: true }
    })
}

/// None if the monitor was unplugged in the meantime.
fn describe(m: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut same) = (96, 96);
    unsafe {
        if m.is_invalid() || !GetMonitorInfoW(m, &mut info).as_bool() { return None }
        if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi, &mut same).is_err() { dpi = 96 }
    }
    let rect = |r: RECT| Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
    Some(Monitor { handle: m.0 as isize, rect: rect(info.rcMonitor), work: rect(info.rcWork), dpi, primary: info.dwFlags & MONITORINFOF_PRIMARY != 0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP};

    /// Test programs have no manifest, so they must ask for physical pixels themselves.
    fn physical() { unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); } }

    #[test] fn monitors_make_sense() {
        physical();
        let all = all(); println!("{all:#?}");
        assert_eq!(all.iter().filter(|m| m.primary).count(), 1);
        for m in &all {
            assert!(m.rect.width() >= 640 && m.rect.height() >= 480 && (96..=960).contains(&m.dpi), "{m:?}");
            assert_eq!(m.work.intersect(&m.rect), Some(m.work));
            if m.primary { assert_eq!((m.rect.left, m.rect.top), (0, 0)) }
            for other in &all { assert!(other == m || other.rect.intersect(&m.rect).is_none()) }
        }
        assert!(all.contains(&under_pointer()));
        assert!(main().primary);
    }
    #[test] fn a_window_is_found_on_its_monitor_even_when_hidden() {
        physical();
        let w = crate::pump::window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "test").unwrap();
        for m in all() {
            unsafe { SetWindowPos(w.h(), None, m.rect.left + 50, m.rect.top + 50, 100, 100, SWP_NOACTIVATE | SWP_NOZORDER) }.unwrap();
            assert_eq!(of_window(w), m);
        }
        unsafe { DestroyWindow(w.h()) }.unwrap();
        assert!(of_window(w).primary); assert!(of_window(Win(0)).primary);
    }
}
