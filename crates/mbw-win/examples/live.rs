//! The first live run (DESIGN 16): hook and engine for 60 seconds, without guard, tray and helpers. Then it ends by itself; Ctrl+C ends it at once.
//!
//!     cargo build --release -p mbw-win --example live
//!     target\release\examples\live.exe
//!
//! Built before the test, not during it: a build that runs at the same time slows down the keys.
//!
//! It prints no key and no shortcut that was pressed. At the end it says whether Windows' key state inside the callback is what the engine relies on
//! (DESIGN 18, first row).
use mbw_core::{cmd::Cmd, config::Config, rules::Rules};
use mbw_win::hook::{self, Hook, HookMsg, STATE_CHECK};
use mbw_win::pump::{self, Handler, Mailbox};
use mbw_win::{Win, devices, inject, launch, shared::Shared};
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows::Win32::UI::WindowsAndMessaging::{SetTimer, WM_HOTKEY, WM_TIMER};
use windows::core::BOOL;

const RUN: Duration = Duration::from_secs(60);

enum Msg { Toggled, Stop }
/// `say`: this thread has the timer that ends the test, and it must never wait for the console, which stands still while text is selected there.
struct Live { hook: Hook, shared: &'static Shared, start: Instant, toggled: Option<Instant>, say: Sender<String> }
impl Live {
    fn is_on(&self) -> bool { self.shared.enabled.load(Relaxed) == 1 }
}
impl Handler for Live {
    type Msg = Msg;
    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Toggled => { self.toggled = Some(Instant::now()); let _ = self.say.send(format!("Switched {}.", if self.is_on() { "on" } else { "off" })); }
            Msg::Stop => pump::quit(0),
        }
    }
    fn on_window(&mut self, _w: Win, msg: u32, _wp: usize, _lp: isize) -> Option<isize> {
        match msg {
            WM_TIMER => if self.start.elapsed() >= RUN { pump::quit(0) },
            // Windows' own hotkey: works while the hook is gone. Right after the hook has toggled it would undo that (DESIGN 9.4).
            WM_HOTKEY => if self.toggled.is_none_or(|t| t.elapsed() > Duration::from_millis(300)) {
                let on = !self.is_on();
                if self.hook.send(HookMsg::Enable { on, by_hotkey: true }) { let _ = self.say.send(format!("Switched {} by Windows' hotkey.", if on { "on" } else { "off" })); }
            },
            _ => return None,
        }
        Some(0)
    }
}

static STOP: OnceLock<Mailbox<Msg>> = OnceLock::new();
static ENDED: AtomicBool = AtomicBool::new(false);
/// Ending the process always removes the hook, whatever hangs. `exit` would let every DLL clean up first, and that can hang as well.
fn end_now(code: i32) -> ! {
    briefly(inject::release_modifiers); // with a hanging hook each key waits for Windows' time limit
    unsafe { let _ = TerminateProcess(GetCurrentProcess(), code as u32); }
    std::process::abort()
}
/// Waits for `f` no longer than a moment.
fn briefly(f: impl FnOnce() + Send + 'static) {
    let (done, end) = channel::<()>();
    let _ = std::thread::Builder::new().spawn(move || { let _done = done; f() });
    let _ = end.recv_timeout(Duration::from_millis(300));
}

windows::core::link!("kernel32.dll" "system" fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> BOOL>, add: BOOL) -> BOOL);
windows::core::link!("kernel32.dll" "system" fn GetStdHandle(kind: u32) -> *mut core::ffi::c_void);
windows::core::link!("kernel32.dll" "system" fn FlushConsoleInputBuffer(input: *mut core::ffi::c_void) -> BOOL);
/// Ctrl+C, Ctrl+Break, or the window is being closed. Runs on a thread of its own. Windows may end the process when this returns, so it waits for the clean end.
unsafe extern "system" fn on_ctrl_c(_: u32) -> BOOL {
    if let Some(stop) = STOP.get() { stop.post(Msg::Stop); }
    for _ in 0..30 { if ENDED.load(Relaxed) { return true.into() } std::thread::sleep(Duration::from_millis(100)) }
    end_now(3)
}
/// What was typed into this window would be carried out as commands by the shell that gets the console back.
fn forget_typed_text() { const STDIN: u32 = -10i32 as u32; unsafe { let _ = FlushConsoleInputBuffer(GetStdHandle(STDIN)); } }
fn in_words(v: Option<bool>) -> &'static str { match v { Some(true) => "as expected", Some(false) => "NOT AS EXPECTED", None => "too few keys to say" } }

fn main() {
    if launch::guard_runs() { println!("MacButWindows is running already. Quit it first."); std::process::exit(1) }
    // First the keys, because printing can fail. Only the place is printed: the text of a panic may hold a number that stands for a key.
    std::panic::set_hook(Box::new(|p| {
        briefly(inject::release_modifiers);
        if let Some((file, line)) = p.location().map(|l| (l.file().to_string(), l.line())) { briefly(move || { let _ = writeln!(std::io::stderr(), "Stopped by an error in {file} line {line}."); }) }
        end_now(101)
    }));
    if !unsafe { SetConsoleCtrlHandler(Some(on_ctrl_c), true.into()) }.as_bool() { println!("Ctrl+C could not be prepared, so nothing was started."); std::process::exit(1) }
    // If this thread should hang, the test still ends.
    std::thread::spawn(|| { std::thread::sleep(RUN + Duration::from_secs(2)); if !ENDED.load(Relaxed) { end_now(3) } });

    let keyboards = devices::look();
    let rules = Rules::new(&Config::default(), keyboards.apple, keyboards.driver, false);
    let shared: &'static Shared = Box::leak(Box::default());
    shared.enabled.store(1, Relaxed);
    STATE_CHECK.switch_on();
    println!("For at most about a minute the keyboard works as on a Mac. Then this ends by itself. Ctrl+C in this window ends it at once, unless text is selected here. Closing this window ends it too.");
    println!("Now click into an empty test document. {} switches it off and on. Please type normal text and use cmd, option, ctrl and shift a lot.", rules.toggle);
    println!("Not part of this test: quitting, closing and hiding windows, cmd+Tab, brightness, screenshots, Quick Look, Eject.");

    let (say, lines) = channel::<String>();
    let printer = std::thread::spawn(move || for l in lines { println!("{l}") });
    let result = pump::run("MacButWindows live test", |w, mail| {
        let _ = STOP.set(mail.clone());
        let watch = !hook::register_toggle(w, rules.toggle);
        let hook = match Hook::start(rules, watch, shared, move |c| if c == Cmd::Toggle { mail.post(Msg::Toggled); }) {
            Ok(h) => h,
            Err(e) => { println!("Windows refused the keyboard hook: {}", e.message()); end_now(1) }
        };
        if unsafe { SetTimer(Some(w.h()), 1, 250, None) } == 0 { println!("No timer, so nothing would end this test."); end_now(1) }
        Live { hook, shared, start: Instant::now(), toggled: None, say }
    });
    // `run` has dropped `Live` and with it the hook, and Windows drops the hotkey with the window.
    inject::release_modifiers();
    ENDED.store(true, Relaxed);
    let _ = printer.join();
    forget_typed_text();
    println!("Ended{}. The keyboard is a plain Windows keyboard again.", if result.is_ok() { "" } else { " early" });
    println!("Windows' key state inside the hook, keys that pass: {}", in_words(STATE_CHECK.passed.verdict()));
    println!("Windows' key state inside the hook, hidden keys:    {}", in_words(STATE_CHECK.hidden.verdict()));
    println!("Slowest key: {:.1} ms. Times Windows dropped the hook: {}.", shared.worst_callback_us.load(Relaxed) as f64 / 1000.0, shared.dropped.load(Relaxed));
    println!("Longest pause of the keyboard thread: {} ms. About 100 is normal; from 300 on, keys may have gone past it.", shared.worst_gap_ms.load(Relaxed));
}
