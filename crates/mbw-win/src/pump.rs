//! One window procedure for every window thread we own, and a mailbox that wakes it.
use crate::{Win, wide};
use mbw_core::geom::Rect;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::AcqRel};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

const WAKE: u32 = WM_APP + 77;
/// Mail handled per wake-up. Then other window messages get their turn.
const BATCH: usize = 32;

/// Posting never blocks and never waits for the receiver. False: the thread is gone or 256 messages behind.
pub struct Mailbox<T> { tx: SyncSender<T>, bell: Bell }
impl<T> Clone for Mailbox<T> { fn clone(&self) -> Self { Mailbox { tx: self.tx.clone(), bell: self.bell.clone() } } }
impl<T: Send + 'static> Mailbox<T> {
    pub fn post(&self, t: T) -> bool { self.tx.try_send(t).is_ok() && self.bell.ring() }
}
/// At most one wake-up waits in the thread's queue, which Windows limits to 10,000 messages.
#[derive(Clone)]
struct Bell { to: Win, rung: Arc<AtomicBool> }
impl Bell {
    fn ring(&self) -> bool {
        if self.rung.swap(true, AcqRel) { return true }
        let ok = unsafe { PostMessageW(Some(self.to.h()), WAKE, WPARAM(0), LPARAM(0)) }.is_ok();
        if !ok { self.rung.swap(false, AcqRel); }
        ok
    }
}

/// The state of one window thread.
pub trait Handler: 'static {
    type Msg: Send + 'static;
    fn on_msg(&mut self, m: Self::Msg);
    /// Messages of every window this thread created with `window`. None means "do what Windows does by default".
    /// Not called while another call into the handler is running; that message gets the default treatment.
    fn on_window(&mut self, _w: Win, _msg: u32, _wp: usize, _lp: isize) -> Option<isize> { None }
}
trait Dyn { fn drain(&mut self); fn window(&mut self, w: Win, m: u32, wp: usize, lp: isize) -> Option<isize>; fn any(&mut self) -> &mut dyn Any; }
struct Slot<H: Handler> { h: H, rx: Receiver<H::Msg>, bell: Bell }
impl<H: Handler> Dyn for Slot<H> {
    fn drain(&mut self) {
        self.bell.rung.swap(false, AcqRel); // before looking: mail that comes now rings again
        for _ in 0..BATCH { let Ok(m) = self.rx.try_recv() else { return }; self.h.on_msg(m) }
        self.bell.ring();
    }
    fn window(&mut self, w: Win, m: u32, wp: usize, lp: isize) -> Option<isize> { self.h.on_window(w, m, wp, lp) }
    fn any(&mut self) -> &mut dyn Any { &mut self.h }
}
thread_local! {
    static SLOT: RefCell<Option<Box<dyn Dyn>>> = const { RefCell::new(None) };
    static QUIT: Cell<Option<i32>> = const { Cell::new(None) };
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // `with` would panic, and so end the process, if a message comes while the thread is leaving and has cleaned up already.
    let r = SLOT.try_with(|s| match s.try_borrow_mut() {
        Ok(mut s) => match s.as_mut() { Some(s) if m == WAKE => { s.drain(); Some(0) } Some(s) => s.window(h.into(), m, wp.0, lp.0), None => None },
        // Busy: come back when the current call has finished.
        Err(_) => { if m == WAKE { unsafe { let _ = PostMessageW(Some(h), WAKE, WPARAM(0), LPARAM(0)); } } None }
    });
    match r { Ok(Some(r)) => LRESULT(r), _ => unsafe { DefWindowProcW(h, m, wp, lp) } }
}

/// Creates a window whose messages go to this thread's handler. The class is shared by all our windows, so other code can recognise them.
pub const CLASS: &str = "MacButWindows";
pub fn window(ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, title: &str) -> windows::core::Result<Win> {
    unsafe {
        let (c, t, inst) = (wide(CLASS), wide(title), GetModuleHandleW(None)?);
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: PCWSTR(c.as_ptr()), hCursor: LoadCursorW(None, IDC_ARROW)?, hbrBackground: HBRUSH::default(), ..Default::default() };
        RegisterClassW(&wc); // fails harmlessly the second time
        Ok(CreateWindowExW(ex, PCWSTR(c.as_ptr()), PCWSTR(t.as_ptr()), style, 0, 0, 0, 0, None, None, Some(inst.into()), None)?.into())
    }
}

/// Ends this thread's `run`. Use this instead of `PostQuitMessage`. It does not get through to an open menu: close that first, with `EndMenu`.
pub fn quit(code: i32) { QUIT.set(Some(code)); unsafe { PostQuitMessage(code) } }

/// Runs this thread's message loop until `quit`. The hidden window is top-level, so broadcasts such as TaskbarCreated arrive.
pub fn run<H: Handler>(title: &str, make: impl FnOnce(Win, Mailbox<H::Msg>) -> H) -> windows::core::Result<i32> {
    let w = window(WS_EX_TOOLWINDOW, WS_POPUP, title)?;
    let (tx, rx) = sync_channel(256);
    let bell = Bell { to: w, rung: Arc::new(AtomicBool::new(false)) };
    let h = make(w, Mailbox { tx, bell: bell.clone() });
    SLOT.with(|s| *s.borrow_mut() = Some(Box::new(Slot { h, rx, bell })));
    unsafe {
        let _ = PostMessageW(Some(w.h()), WAKE, WPARAM(0), LPARAM(0));
        let mut m = MSG::default();
        let code = loop {
            // Windows hands out timers and WM_QUIT only when no posted message waits. A stream of mail would hold them back for ever.
            if let Some(code) = QUIT.get() { break code }
            let timer = PeekMessageW(&mut m, None, WM_TIMER, WM_TIMER, PM_REMOVE).as_bool() && m.message == WM_TIMER;
            if !timer && GetMessageW(&mut m, None, 0, 0).0 <= 0 { break m.wParam.0 as i32 }
            let _ = TranslateMessage(&m); DispatchMessageW(&m);
        };
        let gone = SLOT.with(|s| s.borrow_mut().take()); drop(gone);
        let _ = DestroyWindow(w.h());
        Ok(code)
    }
}
/// For code that runs inside a nested loop (tray menu) and needs the handler back.
pub fn with<H: Handler, R>(f: impl FnOnce(&mut H) -> R) -> Option<R> { SLOT.try_with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().and_then(|s| s.any().downcast_mut::<H>().map(f)))).ok().flatten() }

/// Shows one of our windows at `r`, above all others. It does not get the focus.
pub fn show_on_top(w: Win, r: Rect) { unsafe { let _ = SetWindowPos(w.h(), Some(HWND_TOPMOST), r.left, r.top, r.width(), r.height(), SWP_NOACTIVATE | SWP_SHOWWINDOW); } }
pub fn hide(w: Win) { unsafe { let _ = ShowWindow(w.h(), SW_HIDE); } }
/// For a window of the calling thread. One that is gone already is ignored.
pub fn destroy(w: Win) { unsafe { let _ = DestroyWindow(w.h()); } }
/// `on_window` gets WM_TIMER with `id` as `wp` every `ms` until `stop_timer`. The same id again starts the time over.
pub fn start_timer(w: Win, id: usize, ms: u32) { unsafe { SetTimer(Some(w.h()), id, ms, None); } }
pub fn stop_timer(w: Win, id: usize) { unsafe { let _ = KillTimer(Some(w.h()), id); } }

#[cfg(test)]
mod tests {
    use super::*;
    // A panic in a handler ends the whole test program, with all other tests. So the handlers do not mind if their test has given up waiting.
    struct T { n: u32, out: std::sync::mpsc::Sender<u32> }
    impl Handler for T { type Msg = u32; fn on_msg(&mut self, m: u32) { self.n += m; if m == 0 { let _ = self.out.send(self.n); quit(7) } } }
    /// Mail that never stops must not keep window messages and timers waiting.
    #[test] fn a_flood_does_not_starve_the_window() {
        struct F { me: Mailbox<()>, ticks: u32, out: std::sync::mpsc::Sender<u32> }
        impl Handler for F {
            type Msg = ();
            fn on_msg(&mut self, _: ()) { self.me.post(()); self.me.post(()); } // refills itself for ever
            fn on_window(&mut self, _w: Win, m: u32, _: usize, _: isize) -> Option<isize> { if m == WM_TIMER { self.ticks += 1; if self.ticks == 3 { let _ = self.out.send(self.ticks); quit(0) } return Some(0) } None }
        }
        let (otx, orx) = std::sync::mpsc::channel(); let (dtx, drx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { run("flood", |w, b| { b.post(()); unsafe { SetTimer(Some(w.h()), 1, 20, None); } F { me: b, ticks: 0, out: otx } }).unwrap(); dtx.send(()).unwrap() });
        let s = std::time::Duration::from_secs(5); assert_eq!(orx.recv_timeout(s), Ok(3)); assert_eq!(drx.recv_timeout(s), Ok(()));
    }
    #[test] fn a_timer_runs_until_it_is_stopped() {
        struct C { w: Win, ticks: u32, out: std::sync::mpsc::Sender<u32> }
        impl Handler for C {
            type Msg = ();
            fn on_msg(&mut self, _: ()) {}
            fn on_window(&mut self, w: Win, m: u32, id: usize, _: isize) -> Option<isize> {
                if (m, w) != (WM_TIMER, self.w) { return None }
                if id == 2 { let _ = self.out.send(self.ticks); quit(0); return Some(0) }
                self.ticks += 1; if self.ticks == 3 { stop_timer(w, 1); start_timer(w, 2, 150) } Some(0)
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || run("timer", |w, _| { start_timer(w, 1, 10); hide(w); C { w, ticks: 0, out: tx } }));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(3));
    }
    #[test] fn a_message_while_the_thread_leaves_is_harmless() {
        struct Late(Win, std::sync::mpsc::Sender<bool>);
        impl Drop for Late { fn drop(&mut self) { unsafe { SendMessageW(self.0.h(), WM_APP, None, None); } let _ = self.1.send(with(|_: &mut T| ()).is_none()); } }
        // What a thread used first is dropped last, so this one still sends when the rest has gone.
        thread_local! { static LATE: RefCell<Option<Late>> = const { RefCell::new(None) }; }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { LATE.set(None); SLOT.set(None); LATE.set(Some(Late(window(WS_EX_TOOLWINDOW, WS_POPUP, "late").unwrap(), tx))) });
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(10)), Ok(true));
    }
    #[test] fn mail_arrives_in_order_and_quit_works() {
        let (btx, brx) = std::sync::mpsc::channel(); let (otx, orx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || run("test", |_, b| { btx.send(b).unwrap(); T { n: 0, out: otx } }).unwrap());
        let b = brx.recv().unwrap(); for i in 1..=100 { assert!(b.post(i)); } b.post(0);
        assert_eq!(orx.recv().unwrap(), 5050); assert_eq!(t.join().unwrap(), 7); assert!(!b.post(1));
    }
}
