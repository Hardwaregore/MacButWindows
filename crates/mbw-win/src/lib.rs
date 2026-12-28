//! Everything that talks to Windows and is used by more than one part of the app.
pub mod apps;
pub mod battery;
pub mod brightness;
pub mod consumer;
pub mod devices;
pub mod focus;
pub mod gdi;
mod hid;
pub mod hook;
pub mod inject;
pub mod launch;
pub mod log;
pub mod monitors;
pub mod pipe;
pub mod pump;
pub mod shared;
pub mod store;
pub mod task;

use windows::Win32::Foundation::HWND;
/// A window handle that may cross threads. It can go stale: every use must tolerate that.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Win(pub isize);
impl Win {
    pub fn h(self) -> HWND { HWND(self.0 as *mut _) }
    pub fn is_none(self) -> bool { self.0 == 0 }
}
impl From<HWND> for Win { fn from(h: HWND) -> Win { Win(h.0 as isize) } }

/// UTF-16 with a closing zero.
pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
