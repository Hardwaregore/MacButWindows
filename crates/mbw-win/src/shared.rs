//! Memory shared by the guard and the engine it started. Survives an engine crash.
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Memory::*;
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use windows::core::{Error, Result};

#[repr(C)]
#[derive(Default)]
pub struct Shared {
    /// `QueryUnbiasedInterruptTime` in ms, written by the HOOK thread every 100 ms. 0 = not started yet: the engine may still be waiting for Explorer (DESIGN 2.4).
    pub beat_ms: AtomicU64,
    /// The same from the main thread, from its first moment on.
    pub main_beat_ms: AtomicU64,
    /// The engine leaves cleanly when this process ends.
    pub guard_pid: AtomicU32,
    /// 1 on, 0 off. Written by the hook thread, and by main just before it ends an engine whose hook thread is stuck. A restarted engine starts in this state.
    pub enabled: AtomicU32,
    /// 1: the user has quit the app. The hook goes first and its thread beats no more, while the rest may take some seconds. Whatever happens now, no new engine.
    pub leaving: AtomicU32,
    /// Counters for the log: key events, hook reinstalls, times Windows had dropped the hook, slowest callback in µs.
    pub events: AtomicU32, pub rehooks: AtomicU32, pub dropped: AtomicU32, pub worst_callback_us: AtomicU32,
    /// The longest time between two beats of the hook thread, normally 100 ms. Sleep counts as well, so it is only for `examples/live.rs`.
    pub worst_gap_ms: AtomicU32,
    /// Where the engine panicked: line, and the end of the source file's name. Written by the panic hook without allocating, logged by the guard.
    pub panic_line: AtomicU32, pub panic_file: [AtomicU8; 32],
}

/// Windows only knows the size of a section in whole pages. The mark tells ours from any other that a wrong handle number happens to hit.
#[repr(C)]
struct Section { shared: Shared, mark: AtomicU64 }
const SIZE: usize = size_of::<Section>();
const MARK: u64 = 0x4D42_5753_4543_0000 + SIZE as u64;

/// The view is never unmapped: both processes use it until they end.
fn map(h: HANDLE) -> Result<&'static Section> {
    let view = unsafe { MapViewOfFile(h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, SIZE) };
    if view.Value.is_null() { return Err(Error::from_thread()) }
    Ok(unsafe { &*view.Value.cast::<Section>() })
}

/// Guard side, with `enabled` = 1. The handle is inheritable; pass its number on the engine's command line.
pub fn create() -> Result<(isize, &'static Shared)> {
    let inherit = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, bInheritHandle: true.into(), ..Default::default() };
    // No name, so no other program can open it.
    let h = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, Some(&inherit), PAGE_READWRITE, 0, SIZE as u32, None) }?;
    let s = match map(h) { Ok(s) => s, Err(e) => { unsafe { let _ = CloseHandle(h); } return Err(e) } };
    s.shared.enabled.store(1, Relaxed);
    s.mark.store(MARK, Relaxed);
    Ok((h.0 as isize, &s.shared))
}
/// Engine side. None if the handle is not a section of the right size.
pub fn open(handle: isize) -> Option<&'static Shared> {
    let s = map(HANDLE(handle as *mut _)).ok()?;
    if s.mark.load(Relaxed) == MARK { return Some(&s.shared) }
    unsafe { let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: std::ptr::from_ref(s) as *mut _ }); }
    None
}
/// Stands still while the PC sleeps, so waking up does not look like a hang.
pub fn now_ms() -> u64 {
    let mut t = 0;
    unsafe { let _ = QueryUnbiasedInterruptTime(&mut t); }
    t / 10_000
}
/// Engine exit codes. Anything else counts as a crash.
pub mod exit { pub const QUIT: i32 = 0; pub const RESTART: i32 = 10; pub const STARTED_ELSEWHERE: i32 = 11; pub const PANIC: i32 = 12; }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn both_sides_see_the_same_memory() {
        let (h, guard) = create().unwrap(); let engine = open(h).unwrap();
        assert!(!std::ptr::eq(guard, engine)); assert_eq!((engine.enabled.load(Relaxed), engine.beat_ms.load(Relaxed)), (1, 0));
        engine.beat_ms.store(5, Relaxed); engine.panic_file[31].store(b'x', Relaxed);
        assert_eq!((guard.beat_ms.load(Relaxed), guard.panic_file[31].load(Relaxed)), (5, b'x'));
    }
    #[test] fn other_handles_are_refused() {
        for h in [0, -1, 0x7FFF_FFF0] { assert!(open(h).is_none()); }
        // A section of somebody else, and a handle that is no section.
        let other = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, SIZE as u32, None) }.unwrap(); assert!(open(other.0 as isize).is_none());
        let event = unsafe { windows::Win32::System::Threading::CreateEventW(None, true, false, None) }.unwrap(); assert!(open(event.0 as isize).is_none());
        unsafe { CloseHandle(other).unwrap(); CloseHandle(event).unwrap() }
    }
    #[test] fn the_clock_counts_milliseconds() {
        let (a, start) = (now_ms(), std::time::Instant::now()); std::thread::sleep(std::time::Duration::from_millis(60));
        let (d, real) = (now_ms() - a, start.elapsed().as_millis() as u64); assert!(d.abs_diff(real) < 300 && d >= 40, "{d} instead of {real}");
    }
}
