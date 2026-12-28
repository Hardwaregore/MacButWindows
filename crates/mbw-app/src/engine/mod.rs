#![allow(unsafe_code)]
//! The resident process: hook, tray, window commands, settings. Never starts a program except through `launch::start_helper`.
//!
//! `Main` makes the decisions of the main thread. It knows Windows and the other processes only through `World`, so the tests run it against
//! a pretend one. The last part of the file is the real one.
pub mod desk;
pub mod osd;
pub mod switcher;
pub mod tray;
use desk::DeskMsg;
use mbw_core::cmd::Cmd;
use mbw_core::config::{Config, TopRow};
use mbw_core::driver::{self, Integration};
use mbw_core::key::{Chord, Mods, vk};
use mbw_core::proto::{BUILD, Battery, BatterySource, FromEngine, Notes, Problem, Role, State, ToEngine};
use mbw_core::rules::Rules;
use mbw_win::battery::{self, Clock};
use mbw_win::brightness::{self, BrightMsg, Shown};
use mbw_win::consumer::Consumer;
use mbw_win::devices::{self, Keyboards};
use mbw_win::focus::{MODES, Modes};
use mbw_win::hook::{self, Hook, HookMsg};
use mbw_win::launch::{self, Child, DesktopUser, Helper};
use mbw_win::pipe::{ConnId, PipeEvent, Server, What};
use mbw_win::pump::{self, Handler, Mailbox};
use mbw_win::shared::{self, Shared, exit, now_ms};
use mbw_win::store::{self, Loaded};
use mbw_win::{Win, inject, log, task};
use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::Duration;
use tray::{MenuChoice, Tray, TrayEvent};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, HWND, WAIT_TIMEOUT};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::{GetCurrentProcess, INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, TerminateProcess, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::GUID;

/// Everything the main thread reacts to, besides window messages.
#[derive(Debug)]
pub enum MainMsg {
    /// From the hook: on/off shortcut, shortcut for the settings window, lock, helper windows.
    Toggle, Recorded(Chord), Lock, ForceQuit, /** The list of drives. */ Eject, /** Restart, sleep, shut down. */ Power,
    /// For the agent.
    ToAgent(FromEngine),
    Pipe(PipeEvent<ToEngine>),
    Brightness(Shown),
    // Answers of our own threads.
    Loaded(Config, Loaded), Saved(bool),
    /// `n`: the newest question this answers.
    Facts { n: u32, start_at_login: bool, peek_running: bool },
    /// Without the guard nobody would clean up after a crash, so we leave as well.
    GuardGone,
}

// ---- Where the commands of the hook go ----

#[derive(Debug)]
enum To { Main(MainMsg), Desk(DeskMsg), Bright(BrightMsg) }
/// Runs inside the hook callback: no allocation, no waiting.
fn route(c: Cmd) -> To {
    match c {
        Cmd::Toggle => To::Main(MainMsg::Toggle),
        Cmd::Recorded(chord) => To::Main(MainMsg::Recorded(chord)),
        Cmd::Lock => To::Main(MainMsg::Lock),
        Cmd::ForceQuit => To::Main(MainMsg::ForceQuit),
        Cmd::EjectDrives => To::Main(MainMsg::Eject),
        Cmd::PowerDialog => To::Main(MainMsg::Power),
        Cmd::Switch(op) => To::Desk(DeskMsg::Switch(op)),
        Cmd::Cycle { back } => To::Desk(DeskMsg::Cycle { back }),
        Cmd::CycleEnd => To::Desk(DeskMsg::CycleEnd),
        Cmd::QuitApp => To::Desk(DeskMsg::Quit),
        Cmd::CloseWindow => To::Desk(DeskMsg::Close),
        Cmd::Minimize => To::Desk(DeskMsg::Minimize),
        Cmd::HideApp => To::Desk(DeskMsg::Hide),
        Cmd::Brightness(steps) => To::Bright(BrightMsg::Step(steps)),
        Cmd::Shot { area, clipboard } => To::Main(MainMsg::ToAgent(FromEngine::Shot { area, clipboard })),
        Cmd::Overlay(key) => To::Main(MainMsg::ToAgent(FromEngine::Overlay(key))),
        Cmd::QuickLook(op) => To::Main(MainMsg::ToAgent(FromEngine::QuickLook(op))),
        Cmd::AppSettings => To::Main(MainMsg::ToAgent(FromEngine::AppSettings)),
        // The hook has waited until the hand let go: Windows does not know the keys that it hides, so nobody else could.
        Cmd::DisplaysOff => To::Main(MainMsg::ToAgent(FromEngine::DisplaysOff)),
        Cmd::Sleep => To::Main(MainMsg::ToAgent(FromEngine::Sleep)),
    }
}

// ---- What the main thread decides ----

/// What `Main` does to the world outside.
trait World {
    /// In ms. Stands still while the PC sleeps.
    fn now(&self) -> u64;
    /// `Main::tick` in `ms`. Only the last call counts.
    fn wake_in(&mut self, ms: u64);
    /// Starts everything that needs the user's folders. `MainMsg::Loaded` follows. False: Explorer is not there yet.
    fn find_user(&mut self) -> bool;
    fn keyboards(&self) -> Keyboards;
    /// False: another program has this shortcut.
    fn hotkey(&mut self, c: Chord) -> bool;
    /// Hook, pipe, window commands, brightness, tray icon. An error is the code to end with.
    fn begin(&mut self, rules: Rules, watch: bool) -> Result<(), i32>;
    /// False: the hook thread does not take messages any more.
    fn hook(&mut self, m: HookMsg) -> bool;
    fn desk(&mut self, m: DeskMsg);
    fn bright(&mut self, m: BrightMsg);
    fn indicator(&mut self, s: Shown);
    fn icon(&mut self, on: bool);
    fn notify(&mut self, text: &'static str);
    /// For the tooltip of the icon.
    fn battery(&mut self, b: Option<Battery>);
    fn low_battery(&mut self, percent: u8);
    /// Whether to read the brightness keys that Magic Utilities' driver sends as media keys.
    fn media_keys(&mut self, read: bool);
    fn built_in_display(&self) -> bool;
    /// `Main::chosen` follows when the user has picked something.
    fn menu(&mut self, x: i32, y: i32);
    fn say(&mut self, to: ConnId, m: FromEngine);
    fn hang_up(&mut self, id: ConnId);
    /// Gives the process id. None: Explorer is not running, or Windows refuses.
    fn start(&mut self, h: Helper) -> Option<u32>;
    fn agent_lives(&self) -> bool;
    fn end_agent(&mut self);
    /// `MainMsg::Saved` follows.
    fn save(&mut self, c: Config);
    /// `MainMsg::Facts` follows. `stop`: first take the app out of the programs that start at login.
    fn look_up(&mut self, n: u32, stop: bool);
    /// False: refused.
    fn lock(&mut self) -> bool;
    /// Windows tells us when the PC is locked and unlocked.
    fn hears_sessions(&mut self) -> bool;
    /// Leaves in good order.
    fn quit(&mut self, code: i32);
    /// Ends the process at once and lets the guard start a new one. Does not wait for the hook thread.
    fn restart(&mut self);
}

const BEAT_MS: u64 = 1000;
/// The hook thread has this long to switch.
const SWITCH_MS: u64 = 500;
/// Windows' own hotkey can fire for the same key press that the hook has just handled.
const SAME_PRESS_MS: u64 = 300;
/// The agent repeats its reports every second. A report counts for `REPORT_MS`; after `SILENT_MS` without a new one the agent hangs.
const REPORT_MS: u64 = 3000;
const SILENT_MS: u64 = 4000;
/// From the shortcut to the first report. It normally takes 0.2 s.
const OPENS_MS: u64 = 5000;
/// A new program's first start can take more than 5 s.
const AGENT_STARTS_MS: u64 = 20_000;
const RECORD_MS: u64 = 10_000;
/// A repair of Magic Utilities restarts the keyboard, and its driver is back within this time.
const MISSING_MS: u64 = 5000;
/// Right after sign-in the disk is busy, and the wrong settings would be worse than none.
const LOAD_MS: u64 = 30_000;
/// A callback this slow may cost keys, because Windows goes on without us.
const SLOW_US: u32 = 250_000;

/// What happens after some time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Due {
    Beat, FindUser,
    /// The settings file could not be read in time.
    Loading,
    /// Has the hook thread switched?
    Switch,
    /// The keyboard was lent long enough.
    Record,
    /// The PC should be locked by now.
    Lock,
    /// The last change of devices was a moment ago.
    Devices,
    /// Not every change of a driver is announced.
    Keyboards,
    /// Magic Utilities was chosen and has been away for a while.
    Missing,
    /// The agent should have connected, or have reported again.
    AgentHello, Overlay, QuickLook,
    StartAgent, OpenWindows,
    /// Somebody waits for `Facts`.
    Facts,
    Counters,
}
impl Due {
    /// It blames somebody whose message may still wait in our mailbox.
    fn is_silence(self) -> bool { matches!(self, Due::Loading | Due::Lock | Due::AgentHello | Due::Overlay | Due::QuickLook | Due::Facts) }
}

/// What the main window hears from Windows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    Hotkey, Tray(TrayEvent),
    Locked, Unlocked,
    /// Another user, or a remote connection.
    Session,
    Resumed, Monitors, Devices, KeyboardRemoved,
    /// Sign-out, or somebody asks us to end.
    Leave,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind { /** Has not said `Hello`. */ New, Settings, Agent, /** May only say `Quit`. */ OtherBuild }
struct Conn { pid: u32, kind: Kind, /** The number of its question that has no answer yet. */ waits: Option<u32> }
#[derive(Default)]
struct Agent {
    pid: Option<u32>, conn: Option<ConnId>,
    /// It says that its overlay is open.
    overlay: bool,
    /// Times of the restarts.
    restarts: Vec<u64>,
    /// Explorer is not running, so it cannot be started. Logged once.
    waits: bool,
    /// It has been told that it may open the log of Magic Utilities. A new one does not without being told.
    may_read: bool,
}

struct Main<W> {
    world: W, shared: &'static Shared, modes: &'static Modes, elevated: bool,
    due: Vec<(u64, Due)>,
    /// The hook runs.
    begun: bool, ending: bool,
    /// The state that the icon and the settings window show. The hook thread owns the real one, `shared.enabled`.
    on: bool,
    /// What we asked the hook thread for, and until when it has time.
    wanted: Option<(bool, u64)>,
    /// When the hook thread last switched by itself.
    toggled: Option<u64>,
    locked: bool,
    config: Config, keyboards: Keyboards, notes: Notes,
    can_save: bool,
    conns: HashMap<ConnId, Conn>,
    /// The settings window that waits for a shortcut.
    recording: Option<ConnId>,
    questions: u32,
    agent: Agent,
    battery: Option<Battery>,
    /// We read the media keys.
    reads: bool,
    /// The user chose Magic Utilities, but its driver is not there. He hears of it after `Due::Missing`, once.
    missing: bool,
    /// Windows that could not be opened yet, and until when we try.
    wishes: Vec<(Helper, u64)>,
    /// `dropped` and `worst_callback_us` when they were last logged.
    logged: (u32, u32),
}

impl<W: World> Main<W> {
    fn new(world: W, shared: &'static Shared, modes: &'static Modes, elevated: bool) -> Main<W> {
        Main {
            world, shared, modes, elevated, due: vec![], begun: false, ending: false, on: shared.enabled.load(Relaxed) == 1, wanted: None, toggled: None, locked: false,
            config: Config::default(), keyboards: Keyboards::default(), notes: Notes::default(), can_save: false, conns: HashMap::new(), recording: None, questions: 0,
            agent: Agent::default(), battery: None, reads: false, missing: false, wishes: vec![], logged: (0, 0),
        }
    }
    fn start(&mut self) {
        self.happen(Due::Beat);
        self.happen(Due::FindUser);
    }

    // ---- Time ----

    /// Replaces an earlier date for the same thing.
    fn later(&mut self, what: Due, ms: u64) {
        self.never(what);
        self.due.push((self.world.now() + ms, what));
        self.wake();
    }
    fn never(&mut self, what: Due) { self.due.retain(|d| d.1 != what) }
    fn wake(&mut self) {
        if let Some(next) = self.due.iter().map(|d| d.0).min() { self.world.wake_in(next.saturating_sub(self.world.now()).max(10)) }
    }
    fn tick(&mut self) {
        let now = self.world.now();
        while let Some(i) = self.due.iter().position(|d| d.0 <= now) {
            if self.ending { return }
            let (at, what) = self.due.swap_remove(i);
            // If this thread itself was held up, messages may be waiting. Timers come before them, so read them first.
            if what.is_silence() && now - at > 500 { self.later(what, 1000) } else { self.happen(what) }
        }
        self.wake();
    }
    fn happen(&mut self, what: Due) {
        match what {
            Due::Beat => {
                self.shared.main_beat_ms.store(self.world.now().max(1), Relaxed);
                self.later(Due::Beat, BEAT_MS);
                if self.begun { self.beat() }
            }
            // Until then the keyboard stays a plain Windows keyboard: with the default settings, features that the user switched off would work.
            Due::FindUser => if self.world.find_user() { self.later(Due::Loading, LOAD_MS) } else { self.later(Due::FindUser, 500) },
            Due::Loading => { log::note("settings could not be read in time", 0); self.loaded(Config::default(), Loaded::Newer) }
            Due::Switch => self.check_switch(),
            Due::Record => self.end_recording(None),
            Due::Lock => self.world.notify(NOT_LOCKED),
            Due::Devices => self.look_at_devices(),
            Due::Keyboards => { self.check_keyboards(); self.later(Due::Keyboards, 60_000) }
            Due::Missing => {
                self.check_keyboards();
                if self.missing { self.world.notify(driver::MISSING) }
            }
            Due::AgentHello => self.agent_lost("agent did not connect"),
            Due::Overlay | Due::QuickLook => self.agent_lost("agent does not answer"),
            Due::StartAgent => self.start_agent(),
            Due::OpenWindows => self.open_windows(),
            Due::Facts => self.answer(u32::MAX, false),
            Due::Counters => self.log_counters(),
        }
    }
    fn beat(&mut self) {
        self.sync(); // should the hook's message have been lost
        self.world.hears_sessions(); // at sign-in Windows may not be ready for this yet
        if self.agent.pid.is_some() && !self.world.agent_lives() { self.agent_lost("agent ended") }
        let (dropped, worst) = (self.shared.dropped.load(Relaxed), self.shared.worst_callback_us.load(Relaxed));
        if dropped > self.logged.0 || worst > self.logged.1.max(SLOW_US) { self.log_counters() }
    }
    fn log_counters(&mut self) {
        let s = self.shared;
        self.logged = (s.dropped.load(Relaxed), s.worst_callback_us.load(Relaxed));
        log::note("hook: events", s.events.load(Relaxed) as i64);
        log::note("hook: installed again", s.rehooks.load(Relaxed) as i64);
        log::note("hook: dropped by Windows", self.logged.0 as i64);
        log::note("hook: slowest callback in microseconds", self.logged.1 as i64);
        self.later(Due::Counters, 3_600_000);
    }

    // ---- Start and end ----

    fn loaded(&mut self, c: Config, how: Loaded) {
        self.never(Due::Loading);
        match how {
            Loaded::Fresh => log::note("settings: none yet", 0),
            Loaded::Ok => log::note("settings loaded", 0),
            Loaded::Damaged(_) => log::note("settings were damaged, defaults used", 0),
            Loaded::Newer => log::note("settings cannot be used or saved, defaults used", 0),
        }
        self.can_save = how != Loaded::Newer;
        self.notes.not_saved = !self.can_save;
        self.notes.config_was_damaged = matches!(how, Loaded::Damaged(_));
        if self.begun { self.apply(c); return self.tell_settings() } // came after all
        self.config = c;
        self.see_keyboards();
        self.notes.toggle_hotkey_taken = !self.world.hotkey(c.toggle);
        if let Err(code) = self.world.begin(self.rules(), self.notes.toggle_hotkey_taken) { return self.quit(code) }
        self.begun = true;
        self.later(Due::Counters, 3_600_000);
        self.later(Due::Keyboards, 60_000);
        self.tell_readers();
        self.start_agent();
        // The very first start. Otherwise nothing would tell the user that the keyboard has changed: Windows hides new icons.
        if how == Loaded::Fresh { self.open(Helper::Settings) }
    }
    fn quit(&mut self, code: i32) {
        if std::mem::replace(&mut self.ending, true) { return }
        log::note("engine stops, code", code as i64);
        if code == exit::QUIT { self.shared.leaving.store(1, Relaxed) }
        self.world.quit(code);
    }
    /// The new engine starts in the state `on`.
    fn restart(&mut self, on: bool) {
        if std::mem::replace(&mut self.ending, true) { return }
        log::note("keyboard thread does not answer, starting anew", on as i64);
        self.shared.enabled.store(on as u32, Relaxed);
        self.world.restart();
    }

    // ---- Messages ----

    fn hear(&mut self, m: MainMsg) {
        if self.ending { return }
        match m {
            MainMsg::Toggle => {
                self.toggled = Some(self.world.now());
                self.wanted = None; // the hook thread is not stuck, and the user's last word was the shortcut
                // Off and on again before we looked: what was open has to close all the same.
                if !self.sync() { self.close_all() }
            }
            MainMsg::Recorded(chord) => self.recorded(chord),
            MainMsg::Lock => {
                if !self.world.lock() { self.world.notify(NOT_LOCKED) } else if self.world.hears_sessions() { self.later(Due::Lock, 2000) }
            }
            MainMsg::ForceQuit => self.open(Helper::ForceQuit),
            MainMsg::Eject => self.open(Helper::Eject),
            MainMsg::Power => self.open(Helper::Power),
            MainMsg::ToAgent(m) => self.pass_on(m),
            // Dropping the event, and `ack` with it, lets the client go on. So only now that it has been handled.
            MainMsg::Pipe(PipeEvent { id, what, ack }) => { self.pipe(id, what); drop(ack) }
            MainMsg::Brightness(shown) => self.world.indicator(shown),
            MainMsg::Loaded(c, how) => self.loaded(c, how),
            MainMsg::Saved(ok) => if self.notes.not_saved == ok { self.notes.not_saved = !ok; self.tell_settings() },
            MainMsg::Facts { n, start_at_login, peek_running } => {
                let changed = (self.notes.start_at_login, self.notes.peek_running) != (start_at_login, peek_running);
                (self.notes.start_at_login, self.notes.peek_running) = (start_at_login, peek_running);
                self.answer(n, changed);
            }
            MainMsg::GuardGone => { log::note("guard is gone", 0); self.quit(exit::QUIT) }
        }
    }
    fn event(&mut self, e: Event) {
        if self.ending { return }
        match e {
            Event::Leave => return self.quit(exit::QUIT),
            Event::Locked => self.locked = true,
            Event::Unlocked => self.locked = false,
            _ => {}
        }
        if !self.begun { return }
        match e {
            Event::Hotkey => self.pressed_hotkey(),
            Event::Tray(TrayEvent::Toggle) => self.switch(!self.goal(), false),
            Event::Tray(TrayEvent::Menu { x, y }) => self.world.menu(x, y),
            Event::Locked => { self.never(Due::Lock); self.close_all(); self.tell_readers() }
            Event::Unlocked => { self.tell_hook(HookMsg::Blind); self.check_keyboards(); self.tell_readers() }
            Event::Session => self.tell_hook(HookMsg::Blind),
            // The keyboard may need a moment to come back.
            Event::Resumed => { self.tell_hook(HookMsg::Blind); self.world.bright(BrightMsg::Forget); self.later(Due::Keyboards, 500) }
            Event::Monitors => { self.world.bright(BrightMsg::Forget); self.tell_readers() }
            Event::Devices => self.later(Due::Devices, 500),
            Event::KeyboardRemoved => { self.tell_hook(HookMsg::Blind); self.later(Due::Devices, 500) }
            Event::Leave => {}
        }
    }
    /// For the tray menu: on, the switch for standard function keys (None: it would change nothing), the battery.
    fn menu_shows(&self) -> (bool, Option<bool>, Option<String>) {
        (self.goal(), self.with().switch_works().then_some(self.config.top_row == TopRow::Function), battery::menu_line(self.battery, &Clock::now()))
    }
    /// `on` and `function_keys`: what the menu showed.
    fn chosen(&mut self, c: MenuChoice, on: bool, function_keys: bool) {
        if self.ending { return }
        match c {
            MenuChoice::Toggle => self.switch(!on, false),
            MenuChoice::FunctionKeys => self.change(Config { top_row: if function_keys { TopRow::Media } else { TopRow::Function }, ..self.config }),
            MenuChoice::Settings => self.open(Helper::Settings),
            MenuChoice::Quit => self.quit(exit::QUIT),
        }
    }

    // ---- On and off (DESIGN 9.4) ----

    fn enabled(&self) -> bool { self.shared.enabled.load(Relaxed) == 1 }
    fn goal(&self) -> bool { self.wanted.map_or(self.enabled(), |w| w.0) }
    fn pressed_hotkey(&mut self) {
        // The hook has switched, but its message is still on the way.
        if self.wanted.is_none() && self.sync() { self.toggled = Some(self.world.now()) }
        if self.toggled.is_some_and(|t| self.world.now() - t < SAME_PRESS_MS) { return }
        self.switch(!self.goal(), true);
    }
    fn switch(&mut self, on: bool, by_hotkey: bool) {
        if !self.world.hook(HookMsg::Enable { on, by_hotkey }) { return self.restart(on) }
        self.wanted = Some((on, self.world.now() + SWITCH_MS));
        self.later(Due::Switch, 20);
    }
    fn check_switch(&mut self) {
        let Some((on, until)) = self.wanted else { self.sync(); return };
        if self.enabled() == on {
            self.wanted = None;
            if !self.sync() { self.tell_settings() } // whoever asked gets an answer
        } else if self.world.now() >= until { self.restart(on) } else { self.later(Due::Switch, 20) }
    }
    /// Follows the hook thread. False: nothing new.
    fn sync(&mut self) -> bool {
        let on = self.enabled();
        if on == self.on { return false }
        self.on = on;
        log::note("switched on or off", on as i64);
        self.world.icon(on);
        if !on { self.close_all() }
        self.tell_readers();
        self.tell_settings();
        true
    }
    /// Off or locked: nothing of ours stays open, and no key stays lent.
    fn close_all(&mut self) {
        self.world.desk(DeskMsg::Reset);
        if let Some(id) = self.agent.conn { self.world.say(id, FromEngine::CloseAll) }
        self.modes.overlay.clear();
        self.modes.quick_look.clear();
        self.end_recording(None);
    }
    fn tell_hook(&mut self, m: HookMsg) { if !self.world.hook(m) { self.restart(self.goal()) } }

    // ---- Settings ----

    fn with(&self) -> Integration { Integration::new(&self.config, self.keyboards.apple, self.keyboards.driver) }
    fn rules(&self) -> Rules { Rules::new(&self.config, self.keyboards.apple, self.keyboards.driver, self.agent.conn.is_some()) }
    /// After everything the rules depend on.
    fn send_rules(&mut self) {
        self.tell_hook(HookMsg::Rules { rules: self.rules(), watch: self.notes.toggle_hotkey_taken });
        self.tell_readers();
    }
    /// The same decision as in `Rules`, for those who read what Magic Utilities leaves over: brightness keys here, the battery level in the agent.
    fn tell_readers(&mut self) {
        if !self.begun { return }
        let with = self.with();
        // On a notebook these keys already change its own display. One press must not change two.
        let reads = with.may_read && self.on && !self.locked && !self.world.built_in_display();
        if reads != self.reads { self.reads = reads; self.world.media_keys(reads) }
        if let Some(id) = self.agent.conn && with.may_read != self.agent.may_read { self.agent.may_read = with.may_read; self.world.say(id, FromEngine::Battery { log: with.may_read }) }
        self.level(self.battery);
        if with.missing && !self.missing { self.later(Due::Missing, MISSING_MS) }
        self.missing = with.missing;
    }
    /// A value from the log goes together with the integration, even if it was still on its way.
    fn level(&mut self, b: Option<Battery>) {
        let may_read = self.with().may_read;
        let b = b.filter(|b| self.keyboards.apple && (b.source != BatterySource::MagicUtilities || may_read));
        if b == self.battery { return }
        self.battery = b;
        self.world.battery(b);
        self.tell_settings();
    }
    /// `c` has been checked.
    fn apply(&mut self, c: Config) {
        let old = std::mem::replace(&mut self.config, c);
        // If another program had the shortcut, it may have let go of it.
        if c.toggle != old.toggle || self.notes.toggle_hotkey_taken { self.notes.toggle_hotkey_taken = !self.world.hotkey(c.toggle) }
        self.send_rules();
        log::note("settings applied", 0);
    }
    fn change(&mut self, c: Config) {
        if c != self.config {
            let chosen = c.driver_integration != self.config.driver_integration;
            self.apply(c);
            if chosen { self.never(Due::Missing) } // the settings window says it in the same moment
            if self.can_save { self.world.save(c) }
        }
        self.tell_settings();
    }
    fn see_keyboards(&mut self) {
        self.keyboards = self.world.keyboards();
        (self.notes.apple_keyboard, self.notes.driver) = (self.keyboards.apple, self.keyboards.driver);
        log::note("Apple keyboard", self.keyboards.apple as i64);
        log::note("driver for its top row", self.keyboards.driver as i64);
    }
    /// For moments when a driver may have come or gone without a word from Windows. Takes 0.4 ms.
    fn check_keyboards(&mut self) { if self.world.keyboards() != self.keyboards { self.look_at_devices() } }
    fn look_at_devices(&mut self) {
        self.world.bright(BrightMsg::Forget); // it may have been a monitor
        if self.world.keyboards() == self.keyboards { return }
        self.see_keyboards();
        self.send_rules();
        self.tell_settings();
    }
    fn state(&self) -> FromEngine { FromEngine::State(State { enabled: self.on, elevated: self.elevated, config: self.config, notes: self.notes, battery: self.battery }) }
    fn tell_settings(&mut self) {
        let state = self.state();
        for (id, _) in self.conns.iter().filter(|(_, c)| c.kind == Kind::Settings) { self.world.say(*id, state) }
    }
    /// These facts take a while to find out, so the answer comes later, but it does come.
    fn ask(&mut self, id: ConnId, stop: bool) {
        self.questions += 1;
        if let Some(c) = self.conns.get_mut(&id) { c.waits = Some(self.questions) }
        self.world.look_up(self.questions, stop);
        self.later(Due::Facts, 4000);
    }
    fn answer(&mut self, n: u32, everybody: bool) {
        let state = self.state();
        for (id, c) in self.conns.iter_mut().filter(|(_, c)| c.kind == Kind::Settings) {
            if c.waits.take_if(|w| *w <= n).is_some() || everybody { self.world.say(*id, state) }
        }
        if self.conns.values().all(|c| c.waits.is_none()) { self.never(Due::Facts) }
    }

    // ---- Recording a shortcut ----

    fn record(&mut self, id: ConnId) {
        self.end_recording(None); // another window's
        let Some(pid) = self.conns.get(&id).map(|c| c.pid) else { return };
        // While off no hook would see the keys.
        if !self.on { return self.world.say(id, FromEngine::Recorded(None)) }
        self.modes.recorder.store(pid, Relaxed);
        self.modes.recording.set(RECORD_MS);
        self.recording = Some(id);
        self.later(Due::Record, RECORD_MS);
    }
    fn recorded(&mut self, toggle: Chord) {
        let Some(id) = self.recording else { return };
        if toggle == (Chord { mods: Mods::NONE, key: vk::ESC }) { return self.end_recording(None) }
        match (Config { toggle, ..self.config }).check() {
            Ok(_) => self.end_recording(Some(toggle)),
            Err(e) => self.world.say(id, FromEngine::Rejected(e)), // the user may try another one
        }
    }
    /// The window that asked gets `result`.
    fn end_recording(&mut self, result: Option<Chord>) { if let Some(id) = self.stop_recording() { self.world.say(id, FromEngine::Recorded(result)) } }
    fn stop_recording(&mut self) -> Option<ConnId> {
        self.modes.recording.clear();
        self.never(Due::Record);
        self.recording.take()
    }

    // ---- Pipe. Any program of the user can connect (DESIGN 13.4) ----

    fn pipe(&mut self, id: ConnId, what: What<ToEngine>) {
        if self.ending { return }
        let m = match what {
            What::Open { pid } => { self.conns.insert(id, Conn { pid, kind: Kind::New, waits: None }); return }
            What::Closed => return self.closed(id),
            What::Msg(m) => m,
        };
        match (self.conns.get(&id).map(|c| c.kind), m) {
            (Some(Kind::New), ToEngine::Hello { build, role }) => self.hello(id, build, role),
            (None | Some(Kind::New), _) | (_, ToEngine::Hello { .. }) => self.world.hang_up(id),
            (Some(Kind::Settings | Kind::OtherBuild), ToEngine::Quit) => self.quit(exit::QUIT),
            (Some(Kind::OtherBuild), _) => {}
            (Some(Kind::Settings), m) => self.settings_say(id, m),
            (Some(Kind::Agent), m) => self.agent_says(m),
        }
    }
    fn hello(&mut self, id: ConnId, build: u32, role: Role) {
        let Some(c) = self.conns.get_mut(&id) else { return };
        if build != BUILD {
            c.kind = Kind::OtherBuild;
            return self.world.say(id, FromEngine::WrongBuild { running: BUILD });
        }
        match role {
            Role::Settings => c.kind = Kind::Settings,
            Role::Agent if self.agent.pid == Some(c.pid) && self.agent.conn.is_none() => {
                c.kind = Kind::Agent;
                self.agent.conn = Some(id);
                self.never(Due::AgentHello);
                self.send_rules();
            }
            Role::Agent => { log::note("a stranger calls itself the agent", 0); self.world.hang_up(id) }
        }
    }
    fn closed(&mut self, id: ConnId) {
        self.conns.remove(&id);
        if self.recording == Some(id) { self.stop_recording(); }
        if self.agent.conn == Some(id) { self.agent_lost("agent's connection broke") }
    }
    fn settings_say(&mut self, id: ConnId, m: ToEngine) {
        match m {
            ToEngine::GetState => { self.check_keyboards(); self.ask(id, false) }
            ToEngine::DisableStartAtLogin => self.ask(id, true),
            ToEngine::SetEnabled(on) => if on == self.goal() && self.wanted.is_none() { self.sync(); self.world.say(id, self.state()) } else { self.switch(on, false) },
            ToEngine::SetConfig(c) => match c.check() { Ok(c) => self.change(c), Err(e) => self.world.say(id, FromEngine::Rejected(e)) },
            ToEngine::RecordChord => self.record(id),
            // No answer: it could arrive after the next `RecordChord` and end that one.
            ToEngine::CancelRecord => if self.recording == Some(id) { self.stop_recording(); },
            // Handled before, or not for the settings window to say.
            ToEngine::Hello { .. } | ToEngine::Quit | ToEngine::OverlayActive(_) | ToEngine::QuickLookOpen(_) | ToEngine::Problem(_) | ToEngine::Battery(_) => {}
        }
    }

    // ---- Agent ----

    fn agent_says(&mut self, m: ToEngine) {
        // After off and lock its last reports may still be on the way.
        let lend = if self.on && !self.locked { REPORT_MS } else { 0 };
        match m {
            ToEngine::OverlayActive(open) => { self.agent.overlay = open; self.reported(open, Due::Overlay, &self.modes.overlay, lend) }
            ToEngine::QuickLookOpen(open) => self.reported(open, Due::QuickLook, &self.modes.quick_look, lend),
            ToEngine::Battery(b) => self.level(b),
            ToEngine::Problem(Problem::KeyboardBatteryLow(percent)) => self.world.low_battery(percent.min(100)),
            ToEngine::Problem(p) => {
                // Also the answer to a shortcut when no overlay could be opened. A late one from an earlier picture must not take the keys from an open one.
                if !self.agent.overlay { self.reported(false, Due::Overlay, &self.modes.overlay, 0) }
                self.world.notify(in_words(p));
            }
            // Not for the agent to say.
            ToEngine::Hello { .. } | ToEngine::GetState | ToEngine::SetEnabled(_) | ToEngine::SetConfig(_) | ToEngine::RecordChord | ToEngine::CancelRecord | ToEngine::DisableStartAtLogin | ToEngine::Quit => {}
        }
    }
    fn reported(&mut self, open: bool, silence: Due, keys: &'static mbw_win::focus::Until, lend: u64) {
        if open && lend > 0 { keys.set(lend) }
        if !open { keys.clear() }
        if open { self.later(silence, SILENT_MS) } else { self.never(silence) }
    }
    fn pass_on(&mut self, m: FromEngine) {
        let area = matches!(m, FromEngine::Shot { area: true, .. });
        match self.agent.conn {
            Some(id) => { self.world.say(id, m); if area && !self.agent.overlay { self.later(Due::Overlay, OPENS_MS) } }
            // The hook thread has lent Space and Esc to an overlay that will not come.
            None => if area { self.modes.overlay.clear() },
        }
    }
    fn start_agent(&mut self) {
        self.agent.pid = self.world.start(Helper::Agent);
        if self.agent.pid.is_some() { self.agent.waits = false; return self.later(Due::AgentHello, AGENT_STARTS_MS) }
        // Explorer is not running. That is not the agent's fault, so it does not count.
        if !std::mem::replace(&mut self.agent.waits, true) { log::note("agent cannot be started yet", 0) }
        self.later(Due::StartAgent, 2000);
    }
    fn agent_lost(&mut self, why: &'static str) {
        log::note(why, 0);
        let now = self.world.now();
        let Agent { conn, mut restarts, .. } = std::mem::take(&mut self.agent);
        self.world.end_agent();
        if let Some(id) = conn { self.world.hang_up(id) }
        for d in [Due::AgentHello, Due::Overlay, Due::QuickLook] { self.never(d) }
        self.modes.overlay.clear();
        self.modes.quick_look.clear();
        self.level(None); // nobody would tell us when it changes
        self.send_rules(); // Space goes back to Windows, and the shortcuts that need the helper do nothing
        restarts.retain(|t| now - t < 60_000);
        if restarts.len() >= 3 { log::note("agent stays away", 0); return self.world.notify(NO_AGENT) }
        restarts.push(now);
        self.agent.restarts = restarts;
        self.start_agent();
    }

    // ---- Windows of our own ----

    fn open(&mut self, h: Helper) {
        self.wishes.retain(|w| w.0 != h);
        self.wishes.push((h, self.world.now() + 10_000));
        self.open_windows();
    }
    /// If Explorer has just crashed, it comes back within seconds.
    fn open_windows(&mut self) {
        let now = self.world.now();
        for (h, until) in std::mem::take(&mut self.wishes) {
            if self.world.start(h).is_some() { continue }
            if now < until { self.wishes.push((h, until)) } else { log::note("a window could not be opened", 0); self.world.notify(NO_WINDOW) }
        }
        if !self.wishes.is_empty() { self.later(Due::OpenWindows, 500) }
    }
}

const NOT_LOCKED: &str = "Could not lock the PC";
const NO_WINDOW: &str = "The window could not be opened. Please try again.";
const NO_AGENT: &str = "Screenshots and Quick Look have stopped working. To get them back, quit MacButWindows and start it again.";
fn in_words(p: Problem) -> &'static str {
    match p {
        Problem::ScreenshotNotSaved => "The screenshot could not be saved. Check that the disk is not full and that you can save files in your Screenshots folder.",
        Problem::ClipboardBusy => "The screenshot could not be copied because another program is using the clipboard. Please try again.",
        Problem::CaptureFailed => "The screenshot did not work. Please try again.",
        Problem::KeyboardBatteryLow(_) => "The battery of your keyboard is low.", // `World::low_battery` says how low
    }
}

// ---- The real world ----

pub fn run(shared_handle: &str) -> i32 {
    let Some(shared) = shared_handle.parse().ok().and_then(shared::open) else { return FAILED };
    end_on_panic(shared);
    let elevated = launch::is_elevated();
    log::note("engine started, version", BUILD as i64);
    log::note("administrator rights", elevated as i64);
    let ended = pump::run("MacButWindows", |w, mail| {
        let watcher = mail.clone();
        let watched = when_it_ends(shared.guard_pid.load(Relaxed), move || {
            watcher.post(MainMsg::GuardGone);
            // If the main thread hangs, nobody else is left to end us.
            std::thread::sleep(Duration::from_secs(5));
            inject::release_modifiers();
            end_now(exit::QUIT);
        });
        if !watched { mail.post(MainMsg::GuardGone); }
        listen_for_keyboards(w);
        let mut main = Main::new(Real::new(w, mail, shared), shared, &MODES, elevated);
        main.start();
        main
    });
    ended.unwrap_or_else(|e| { log::note("no main window", e.code().0 as i64); FAILED })
}
/// Counts as a crash: the guard tries again.
const FAILED: i32 = 1;

/// Without the clean-up of `exit`, which can hang when another thread does.
fn end_now(code: i32) -> ! {
    unsafe { let _ = TerminateProcess(GetCurrentProcess(), code as u32); }
    std::process::abort()
}
/// The guard writes it to its log. A panic may come from anywhere, also from inside the allocator, so nothing here allocates.
fn end_on_panic(shared: &'static Shared) {
    std::panic::set_hook(Box::new(move |p| {
        if let Some(l) = p.location() { remember(shared, l.file().as_bytes(), l.line()) }
        end_now(exit::PANIC)
    }));
}
fn remember(shared: &Shared, file: &[u8], line: u32) {
    let end = &file[file.len().saturating_sub(shared.panic_file.len())..];
    for (to, from) in shared.panic_file.iter().zip(end) { to.store(*from, Relaxed) }
    shared.panic_line.store(line, Relaxed);
}
/// Calls `then` on a thread of its own. False: there is no such process, or it cannot be watched.
fn when_it_ends(pid: u32, then: impl FnOnce() + Send + 'static) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else { return false }; // never closed: we end with it
    let process = process.0 as isize; // as a number it may go to another thread
    let runs = unsafe { WaitForSingleObject(HANDLE(process as *mut _), 0) } == WAIT_TIMEOUT;
    let wait = move || {
        unsafe { WaitForSingleObject(HANDLE(process as *mut _), INFINITE); }
        then()
    };
    runs && std::thread::Builder::new().name("guard".into()).spawn(wait).is_ok()
}

const KEYBOARDS: GUID = GUID::from_u128(0x884b96c3_56ef_11d1_bc8c_00a0c91405dd); // GUID_DEVINTERFACE_KEYBOARD
/// Without it Windows only says that some device has changed.
fn listen_for_keyboards(w: Win) {
    let filter = DEV_BROADCAST_DEVICEINTERFACE_W { dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32, dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0, dbcc_classguid: KEYBOARDS, ..Default::default() };
    if let Err(e) = unsafe { RegisterDeviceNotificationW(HANDLE(w.h().0), (&raw const filter).cast(), DEVICE_NOTIFY_WINDOW_HANDLE) } { log::note("a removed keyboard will be noticed late", e.code().0 as i64) }
}

/// What a message to the main window means. The tray has already seen it.
fn meaning(msg: u32, wp: usize, lp: isize) -> Option<Event> {
    Some(match (msg, wp as u32) {
        (WM_HOTKEY, _) => Event::Hotkey,
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Event::Locked,
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => Event::Unlocked,
        (WM_WTSSESSION_CHANGE, _) => Event::Session,
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => Event::Resumed,
        (WM_DISPLAYCHANGE, _) => Event::Monitors,
        (WM_DEVICECHANGE, DBT_DEVICEREMOVECOMPLETE) if is_keyboard(lp) => Event::KeyboardRemoved,
        (WM_DEVICECHANGE, _) => Event::Devices,
        // By default Windows would destroy the window and leave the process behind.
        (WM_CLOSE, _) => Event::Leave,
        (WM_ENDSESSION, 1..) => Event::Leave,
        _ => return None,
    })
}
fn is_keyboard(lp: isize) -> bool {
    let about = lp as *const DEV_BROADCAST_HDR;
    // Windows gives the size and kind first, and only this kind has a class.
    unsafe { !about.is_null() && (*about).dbch_devicetype == DBT_DEVTYP_DEVICEINTERFACE && (*about.cast::<DEV_BROADCAST_DEVICEINTERFACE_W>()).dbcc_classguid == KEYBOARDS }
}

const TICK: usize = 1;
impl Handler for Main<Real> {
    type Msg = MainMsg;
    fn on_msg(&mut self, m: MainMsg) { self.hear(m) }
    fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        if w != self.world.w { return self.world.osd.as_mut().is_some_and(|o| o.on_window(w, msg, wp, lp)).then_some(0) }
        if let Some(e) = self.world.tray.as_mut().and_then(|t| t.on_window(msg, wp, lp)) { self.event(Event::Tray(e)); return Some(0) }
        if (msg, wp) == (WM_TIMER, TICK) { self.tick(); return Some(0) }
        // After the tray menu this window has the focus. Alt+F4 must not end the app then. `WM_CLOSE` from elsewhere still does.
        if msg == WM_SYSCOMMAND { return Some(0) }
        let e = meaning(msg, wp, lp)?;
        self.event(e);
        // When Windows has the answer to this one, it may end the process at any moment.
        if msg == WM_ENDSESSION { self.world.store = None }
        Some(if msg == WM_DEVICECHANGE || msg == WM_POWERBROADCAST { 1 } else { 0 })
    }
}

/// The fields are dropped in this order: first the keyboard is free again.
struct Real {
    hook: Option<Hook>,
    tray: Option<Tray>, osd: Option<osd::Osd>,
    store: Option<Store>, server: Option<Server>,
    desk: Option<Mailbox<DeskMsg>>, bright: Option<SyncSender<BrightMsg>>, media: Option<Consumer>,
    user: Option<DesktopUser>, agent: Option<Child>,
    questions: Sender<(u32, bool)>,
    w: Win, mail: Mailbox<MainMsg>, shared: &'static Shared,
    hears_sessions: bool,
    /// Where the menu was asked for, and whether one is on the screen.
    menu_at: Option<(i32, i32)>, menu_open: bool,
}
impl Real {
    fn new(w: Win, mail: Mailbox<MainMsg>, shared: &'static Shared) -> Real {
        let (questions, rx) = channel();
        let to_main = mail.clone();
        // Without the thread the questions stay open, and the settings window gets its answer after `Due::Facts`.
        let _ = std::thread::Builder::new().name("facts".into()).spawn(move || find_out(rx, to_main));
        Real {
            hook: None, tray: None, osd: None, store: None, server: None, desk: None, bright: None, media: None, user: None, agent: None,
            questions, w, mail, shared, hears_sessions: false, menu_at: None, menu_open: false,
        }
    }
    fn try_begin(&mut self, rules: Rules, watch: bool) -> Result<(), (&'static str, windows::core::Error)> {
        // Each of these may take seconds. The guard must not take that for a hang.
        let beat = |shared: &Shared| shared.main_beat_ms.store(now_ms(), Relaxed);
        let desk = desk::start().map_err(|e| ("window commands did not start", e))?;
        beat(self.shared);
        let main = self.mail.clone();
        let bright = brightness::start(move |s| { main.post(MainMsg::Brightness(s)); });
        let (main, to_desk, to_bright) = (self.mail.clone(), desk.clone(), bright.clone());
        let sink = move |c| match route(c) {
            To::Main(m) => { main.post(m); }
            To::Desk(m) => { to_desk.post(m); }
            To::Bright(m) => { let _ = to_bright.try_send(m); }
        };
        let to_bright = bright.clone();
        self.media = Consumer::start(move |steps| { let _ = to_bright.try_send(BrightMsg::Step(steps)); }).map_err(|e| log::note("media keys cannot be read", e.code().0 as i64)).ok();
        (self.desk, self.bright) = (Some(desk), Some(bright));
        self.hook = Some(Hook::start(rules, watch, self.shared, sink).map_err(|e| ("keyboard hook did not start", e))?);
        beat(self.shared);
        let main = self.mail.clone();
        let sid = self.user.as_ref().map_or("", |u| &u.sid);
        self.server = Some(Server::start(sid, move |e| { main.post(MainMsg::Pipe(e)); }).map_err(|e| ("pipe did not start", e))?);
        beat(self.shared);
        self.osd = osd::Osd::new().map_err(|e| log::note("no brightness indicator", e.code().0 as i64)).ok();
        self.tray = Some(Tray::new(self.w, self.shared.enabled.load(Relaxed) == 1));
        Ok(())
    }
}
impl World for Real {
    fn now(&self) -> u64 { now_ms() }
    fn wake_in(&mut self, ms: u64) { pump::start_timer(self.w, TICK, ms as u32) }
    fn find_user(&mut self) -> bool {
        // One each for the log, the settings file and the helpers.
        let (Some(a), Some(b), Some(c)) = (DesktopUser::find(), DesktopUser::find(), DesktopUser::find()) else { return false };
        log::start("engine", a);
        self.store = Store::start(b, self.mail.clone());
        self.user = Some(c);
        true
    }
    fn keyboards(&self) -> Keyboards { devices::look() }
    fn hotkey(&mut self, c: Chord) -> bool { hook::register_toggle(self.w, c) }
    fn begin(&mut self, rules: Rules, watch: bool) -> Result<(), i32> {
        self.try_begin(rules, watch).map_err(|(what, e)| {
            log::note(what, e.code().0 as i64);
            // Only the pipe can say this: somebody else has the name.
            if self.hook.is_some() && e == ERROR_ACCESS_DENIED.into() { exit::STARTED_ELSEWHERE } else { FAILED }
        })
    }
    fn hook(&mut self, m: HookMsg) -> bool { self.hook.as_ref().is_some_and(|h| h.send(m)) }
    fn desk(&mut self, m: DeskMsg) { if let Some(d) = &self.desk { d.post(m); } }
    fn bright(&mut self, m: BrightMsg) { if let Some(b) = &self.bright { let _ = b.try_send(m); } }
    fn indicator(&mut self, s: Shown) { if let Some(o) = &mut self.osd { o.show(s) } }
    fn icon(&mut self, on: bool) { if let Some(t) = &mut self.tray { t.set(on) } }
    fn notify(&mut self, text: &'static str) { if let Some(t) = &self.tray { t.notify(text) } }
    fn battery(&mut self, b: Option<Battery>) { if let Some(t) = &mut self.tray { t.battery(b) } }
    fn low_battery(&mut self, percent: u8) { if let Some(t) = &self.tray { t.notify(&battery::low_text(percent)) } }
    fn media_keys(&mut self, read: bool) { if let Some(m) = &self.media { m.set(read) } }
    fn built_in_display(&self) -> bool { brightness::built_in_display() }
    fn menu(&mut self, x: i32, y: i32) {
        self.menu_at = Some((x, y));
        // Its loop must not run inside a call into `Main`. Windows calls `show_menu` from the message loop, outside of all windows.
        if !self.menu_open { unsafe { SetTimer(None, 0, 0, Some(show_menu)); } }
    }
    fn say(&mut self, to: ConnId, m: FromEngine) { if let Some(s) = &self.server { s.send(to, &m); } }
    fn hang_up(&mut self, id: ConnId) { if let Some(s) = &self.server { s.close(id) } }
    fn start(&mut self, h: Helper) -> Option<u32> {
        let child = launch::start_helper(self.user.as_ref()?, h).ok()?;
        let pid = child.pid;
        if h == Helper::Agent { self.agent = Some(child) }
        Some(pid)
    }
    fn agent_lives(&self) -> bool { self.agent.as_ref().is_some_and(Child::is_alive) }
    fn end_agent(&mut self) { if let Some(a) = self.agent.take() { a.kill() } }
    fn save(&mut self, c: Config) { if !self.store.as_ref().is_some_and(|s| s.save(c)) { self.mail.post(MainMsg::Saved(false)); } }
    fn look_up(&mut self, n: u32, stop: bool) { let _ = self.questions.send((n, stop)); }
    fn lock(&mut self) -> bool { unsafe { LockWorkStation() }.is_ok() }
    fn hears_sessions(&mut self) -> bool {
        self.hears_sessions = self.hears_sessions || unsafe { WTSRegisterSessionNotification(self.w.h(), NOTIFY_FOR_THIS_SESSION) }.is_ok();
        self.hears_sessions
    }
    fn quit(&mut self, code: i32) {
        // `pump::quit` does not get through to an open menu.
        if self.menu_open { unsafe { let _ = EndMenu(); } }
        pump::quit(code)
    }
    fn restart(&mut self) {
        // The icon would stay behind, next to the new one. The last settings must be on the disk.
        (self.tray, self.store) = (None, None);
        log::flush();
        end_now(exit::RESTART)
    }
}

unsafe extern "system" fn show_menu(_: HWND, _: u32, id: usize, _: u32) {
    unsafe { let _ = KillTimer(None, id); }
    type Us = Main<Real>;
    let next = |m: &mut Us| {
        let (x, y) = m.world.menu_at.take()?;
        m.world.menu_open = true;
        Some((m.world.w, x, y, m.menu_shows()))
    };
    // Asked for again while it was open: it appears once more.
    while let Some((w, x, y, (on, function_keys, level))) = pump::with(next).flatten() {
        let choice = tray::menu(w, x, y, on, function_keys, level.as_deref());
        pump::with(|m: &mut Us| {
            m.world.menu_open = false;
            if let Some(c) = choice { m.chosen(c, on, function_keys == Some(true)) }
        });
    }
}

/// Main may be busy for a moment, but this must reach it.
fn tell(main: &Mailbox<MainMsg>, m: impl Fn() -> MainMsg) {
    for _ in 0..100 {
        if main.post(m()) { return }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The settings file, on a thread of its own and with the user's rights. Dropping it waits up to 1 s for the last change.
struct Store { changes: Option<Sender<Config>>, ended: Receiver<()> }
impl Store {
    fn start(user: DesktopUser, main: Mailbox<MainMsg>) -> Option<Store> {
        Store::with(move |changes| {
            let dir = user.roaming.join("MacButWindows");
            let (config, how) = user.as_user(|| store::load(&dir)).unwrap_or((Config::default(), Loaded::Newer));
            tell(&main, || MainMsg::Loaded(config, how));
            keep(changes, |c| {
                let r = user.as_user(|| store::save(&dir, c));
                let code = match &r { Ok(Ok(())) => None, Ok(Err(e)) => Some(e.raw_os_error().unwrap_or(0)), Err(e) => Some(e.code().0) };
                if let Some(code) = code { log::note("settings could not be saved", code as i64) }
                tell(&main, || MainMsg::Saved(code.is_none()));
            })
        })
    }
    fn with(work: impl FnOnce(Receiver<Config>) + Send + 'static) -> Option<Store> {
        let ((tx, rx), (alive, ended)) = (channel(), sync_channel(0));
        std::thread::Builder::new().name("store".into()).spawn(move || { let _alive = alive; work(rx) }).ok()?;
        Some(Store { changes: Some(tx), ended })
    }
    fn save(&self, c: Config) -> bool { self.changes.as_ref().is_some_and(|t| t.send(c).is_ok()) }
}
impl Drop for Store {
    fn drop(&mut self) {
        self.changes = None;
        let _ = self.ended.recv_timeout(Duration::from_secs(1));
    }
}
/// Writes only the newest of the changes that wait.
fn keep(changes: Receiver<Config>, mut write: impl FnMut(&Config)) { while let Ok(first) = changes.recv() { write(&changes.try_iter().last().unwrap_or(first)) } }

/// Task Scheduler and the list of processes can take a while. One answer for all questions that wait.
fn find_out(questions: Receiver<(u32, bool)>, main: Mailbox<MainMsg>) {
    while let Ok(first) = questions.recv() {
        let (n, stop) = questions.try_iter().fold(first, |all, q| (q.0, all.1 || q.1));
        if stop && let Err(e) = task::remove() { log::note("start at login could not be switched off", e.code().0 as i64) }
        let (start_at_login, peek_running) = (task::state(&launch::own_exe()) == task::TaskState::Ready, launch::peek_runs());
        tell(&main, || MainMsg::Facts { n, start_at_login, peek_running });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mbw_core::cmd::{OverlayKey, QuickLookOp, SwitchOp};
    use mbw_core::config::{ConfigError, DriverIntegration, OptionChars};
    use mbw_core::driver::Driver;
    use mbw_core::geom::Rect;
    use mbw_win::focus::Until;
    use std::cell::Cell;
    use std::sync::atomic::AtomicU32;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::core::{PCWSTR, w};

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Did {
        Hotkey, Begin { agent: bool, watch: bool },
        Enable { on: bool, by_hotkey: bool }, Rules { agent: bool, watch: bool }, Blind,
        Desk(DeskMsg), Bright(BrightMsg), Indicator, Icon(bool), Notify(&'static str), Menu(i32, i32), Level(Option<Battery>), Low(u8), Media(bool),
        Say(ConnId, FromEngine), HangUp(ConnId), Start(Helper), EndAgent, Save(Config), LookUp { stop: bool }, Lock, Quit(i32), Restart,
    }
    use Did::{Rules, *};

    struct Pretend {
        did: Vec<Did>, now: u64, wake: u64, shared: &'static Shared,
        user: bool, explorer: bool, keyboards: Keyboards, hotkey_free: bool, begins: Result<(), i32>,
        /// The hook thread: takes messages, and does what they say.
        takes: bool, obeys: bool,
        pid: u32, lives: bool, locks: bool, sessions: bool, built_in: bool,
    }
    impl World for Pretend {
        fn now(&self) -> u64 { self.now }
        fn wake_in(&mut self, ms: u64) { self.wake = self.now + ms }
        fn find_user(&mut self) -> bool { self.user }
        fn keyboards(&self) -> Keyboards { self.keyboards }
        fn hotkey(&mut self, _: Chord) -> bool { self.did.push(Hotkey); self.hotkey_free }
        fn begin(&mut self, r: mbw_core::rules::Rules, watch: bool) -> Result<(), i32> { self.did.push(Begin { agent: r.screenshots, watch }); self.begins }
        fn hook(&mut self, m: HookMsg) -> bool {
            if !self.takes { return false }
            self.did.push(match m {
                HookMsg::Enable { on, by_hotkey } => { if self.obeys { self.shared.enabled.store(on as u32, Relaxed) } Enable { on, by_hotkey } }
                HookMsg::Rules { rules, watch } => Rules { agent: rules.screenshots, watch },
                HookMsg::Blind => Blind,
                HookMsg::Quit => panic!("only `Hook` itself says this"),
            });
            true
        }
        fn desk(&mut self, m: DeskMsg) { self.did.push(Desk(m)) }
        fn bright(&mut self, m: BrightMsg) { self.did.push(Bright(m)) }
        fn indicator(&mut self, _: Shown) { self.did.push(Indicator) }
        fn icon(&mut self, on: bool) { self.did.push(Icon(on)) }
        fn notify(&mut self, text: &'static str) { self.did.push(Notify(text)) }
        fn battery(&mut self, b: Option<Battery>) { self.did.push(Level(b)) }
        fn low_battery(&mut self, percent: u8) { self.did.push(Low(percent)) }
        fn media_keys(&mut self, read: bool) { self.did.push(Media(read)) }
        fn built_in_display(&self) -> bool { self.built_in }
        fn menu(&mut self, x: i32, y: i32) { self.did.push(Menu(x, y)) }
        fn say(&mut self, to: ConnId, m: FromEngine) { self.did.push(Say(to, m)) }
        fn hang_up(&mut self, id: ConnId) { self.did.push(HangUp(id)) }
        fn start(&mut self, h: Helper) -> Option<u32> {
            self.did.push(Start(h));
            if !self.explorer { return None }
            if h == Helper::Agent { self.lives = true; self.pid += 1 }
            Some(self.pid)
        }
        fn agent_lives(&self) -> bool { self.lives }
        fn end_agent(&mut self) { self.lives = false; self.did.push(EndAgent) }
        fn save(&mut self, c: Config) { self.did.push(Save(c)) }
        fn look_up(&mut self, _: u32, stop: bool) { self.did.push(LookUp { stop }) }
        fn lock(&mut self) -> bool { self.did.push(Lock); self.locks }
        fn hears_sessions(&mut self) -> bool { self.sessions }
        fn quit(&mut self, code: i32) { self.did.push(Quit(code)) }
        fn restart(&mut self) { self.did.push(Restart) }
    }
    fn shared() -> &'static Shared { let s: &'static Shared = Box::leak(Box::default()); s.enabled.store(1, Relaxed); s }
    fn modes() -> &'static Modes { Box::leak(Box::new(Modes { overlay: Until::never(), quick_look: Until::never(), recording: Until::never(), recorder: AtomicU32::new(0) })) }

    type Bench = Main<Pretend>;
    const AGENT: ConnId = 1;
    const WINDOW: ConnId = 2;
    const WINDOW_PID: u32 = 77;
    const LEARNED: Config = Config { welcomed: true, ..PLAIN };
    const PLAIN: Config = Config {
        schema: mbw_core::config::SCHEMA, top_row: TopRow::Media, driver_integration: DriverIntegration::Auto, option_chars: OptionChars::Both, text_navigation: true, command_mouse: true, finder_keys: true, quick_look: true, screenshots: true, insert_is_eject: true,
        toggle: Chord { mods: Mods::CTRL.or(Mods::OPT).or(Mods::CMD), key: vk::ESC }, welcomed: false,
    };
    impl Bench {
        /// Before Explorer runs.
        fn cold() -> Bench {
            let s = shared();
            let world = Pretend {
                did: vec![], now: 1000, wake: u64::MAX, shared: s, user: false, explorer: true, keyboards: Keyboards { apple: true, driver: Driver::None }, hotkey_free: true, begins: Ok(()),
                takes: true, obeys: true, pid: 40, lives: false, locks: true, sessions: true, built_in: false,
            };
            let mut m = Main::new(world, s, modes(), true); m.start(); m
        }
        /// Running, with the agent connected.
        fn warm() -> Bench {
            let mut m = Bench::cold(); m.world.user = true; m.pass(500); m.hear(MainMsg::Loaded(LEARNED, Loaded::Ok)); m.agent_comes(AGENT); m.did(); m
        }
        /// As above, with a settings window.
        fn full() -> Bench { let mut m = Bench::warm(); m.window_comes(WINDOW); m.did(); m }
        fn agent_comes(&mut self, id: ConnId) { let pid = self.world.pid; self.pipe(id, What::Open { pid }); self.says(id, ToEngine::Hello { build: BUILD, role: Role::Agent }) }
        fn window_comes(&mut self, id: ConnId) { self.pipe(id, What::Open { pid: WINDOW_PID }); self.says(id, ToEngine::Hello { build: BUILD, role: Role::Settings }) }
        fn says(&mut self, id: ConnId, m: ToEngine) { self.pipe(id, What::Msg(m)) }
        fn did(&mut self) -> Vec<Did> { std::mem::take(&mut self.world.did) }
        /// Time goes by. The agent, if there is one, does nothing.
        fn pass(&mut self, ms: u64) {
            let end = self.world.now + ms;
            while self.world.wake <= end && !self.ending { self.world.now = self.world.wake; self.world.wake = u64::MAX; self.tick() }
            self.world.now = end;
        }
        fn switched_by_hook(&mut self) { let s = self.shared; s.enabled.store(1 - s.enabled.load(Relaxed), Relaxed); self.hear(MainMsg::Toggle) }
        /// The keys lent to overlay, Quick Look and recording.
        fn lent(&self) -> (bool, bool, bool) { (self.modes.overlay.is_on(), self.modes.quick_look.is_on(), self.modes.recording.is_on()) }
        fn now_says(&self, id: ConnId) -> Did { Say(id, self.state()) }
    }
    const CLOSE_ALL: [Did; 2] = [Desk(DeskMsg::Reset), Say(AGENT, FromEngine::CloseAll)];
    fn chord(s: &str) -> Chord { s.parse().unwrap() }

    // ---- Magic Utilities, brightness keys and battery ----

    const WITH: Keyboards = Keyboards { apple: true, driver: Driver::MagicUtilities };
    const WITHOUT: Keyboards = Keyboards { apple: true, driver: Driver::None };
    fn level(source: BatterySource) -> Option<Battery> { Some(Battery { percent: 50, charging: None, source, at: 1000 }) }
    fn tell(log: bool) -> Did { Say(AGENT, FromEngine::Battery { log }) }
    impl Bench {
        fn devices(&mut self, k: Keyboards) { self.world.keyboards = k; self.event(Event::Devices); self.pass(500) }
        /// What became of the readers and the battery.
        fn readers(&mut self) -> Vec<Did> { self.did().into_iter().filter(|d| matches!(d, Level(_) | Low(_) | Media(_) | Notify(_) | Say(_, FromEngine::Battery { .. }))).collect() }
    }
    /// Installed, uninstalled, chosen and switched off while the app runs: the readers follow at once, and no value of the log outlives them.
    #[test] fn the_readers_follow_the_driver_and_the_dropdown() {
        use DriverIntegration::{Auto, MagicUtilities, Off}; let set = |driver_integration| ToEngine::SetConfig(Config { driver_integration, ..LEARNED });
        let mut m = Bench::full(); m.devices(WITH); assert_eq!(m.readers(), [Media(true), tell(true)]);
        let old = level(BatterySource::MagicUtilities); m.says(AGENT, ToEngine::Battery(old)); assert_eq!(m.did(), [Level(old), m.now_says(WINDOW)]); m.says(AGENT, ToEngine::Battery(old)); assert_eq!(m.did(), [], "nothing new");
        m.devices(WITHOUT); assert_eq!(m.readers(), [Media(false), tell(false), Level(None)]); assert_eq!(m.now_says(WINDOW), Say(WINDOW, FromEngine::State(State { battery: None, ..match m.state() { FromEngine::State(s) => s, _ => panic!() } })));
        m.says(AGENT, ToEngine::Battery(old)); assert_eq!(m.did(), [], "it was still on its way"); let own = level(BatterySource::Keyboard); m.says(AGENT, ToEngine::Battery(own)); assert_eq!(m.readers(), [Level(own)]);
        m.devices(WITH); assert_eq!(m.readers(), [Media(true), tell(true)]); m.says(AGENT, ToEngine::Battery(old)); m.did();
        m.says(WINDOW, set(Off)); assert_eq!(m.readers(), [Media(false), tell(false), Level(None)]); m.devices(WITHOUT); m.devices(WITH); assert_eq!(m.readers(), []);
        m.says(WINDOW, set(MagicUtilities)); assert_eq!(m.readers(), [Media(true), tell(true)]); m.devices(WITHOUT); assert_eq!(m.readers(), [Media(false), tell(false)]); m.says(WINDOW, set(Auto)); m.says(WINDOW, set(Auto)); assert_eq!(m.readers(), []);
        // No keyboard, no level.
        m.says(AGENT, ToEngine::Battery(own)); m.did(); m.devices(Keyboards { apple: false, driver: Driver::None }); assert_eq!(m.readers(), [Level(None)]);
    }
    /// A repair of Magic Utilities takes its driver away for a moment. Whoever uninstalls it hears of it once, and whoever chooses it in the window reads it there.
    #[test] fn a_driver_that_stays_away_is_told_once() {
        use DriverIntegration::{Auto, MagicUtilities}; let set = |driver_integration| ToEngine::SetConfig(Config { driver_integration, ..LEARNED }); let told = [Notify(driver::MISSING)];
        let notes = |m: &mut Bench| { let mut l = m.readers(); l.retain(|d| matches!(d, Notify(_))); l };
        let mut m = Bench::full(); m.devices(WITH); m.says(WINDOW, set(MagicUtilities)); m.devices(WITHOUT); m.pass(3000); m.devices(WITH); m.pass(60_000); assert_eq!(notes(&mut m), []);
        m.devices(WITHOUT); m.pass(MISSING_MS - 100); assert_eq!(notes(&mut m), []); m.pass(100); assert_eq!(notes(&mut m), told);
        m.event(Event::Unlocked); m.says(WINDOW, ToEngine::SetConfig(Config { driver_integration: MagicUtilities, finder_keys: false, ..LEARNED })); m.pass(200_000); assert_eq!(notes(&mut m), [], "said once"); m.devices(WITH); m.devices(WITHOUT); m.pass(6000); assert_eq!(notes(&mut m), told, "gone again");
        // It is back, but no word of that has reached us yet.
        m.devices(WITH); m.devices(WITHOUT); m.world.keyboards = WITH; m.pass(6000); assert_eq!(notes(&mut m), []); assert!(m.with().may_read);
        // Chosen while it is not there. Another switch in the same window does not silence a loss that nobody has heard of yet.
        m.says(WINDOW, set(Auto)); m.devices(WITHOUT); m.says(WINDOW, set(MagicUtilities)); m.pass(60_000); assert_eq!(notes(&mut m), []); m.devices(WITH); m.devices(WITHOUT); m.says(WINDOW, ToEngine::SetConfig(Config { driver_integration: MagicUtilities, quick_look: false, ..LEARNED })); m.pass(6000); assert_eq!(notes(&mut m), told);
        // Already so when the app starts.
        let mut m = Bench::cold(); m.world.user = true; m.pass(500); m.hear(MainMsg::Loaded(Config { driver_integration: MagicUtilities, ..LEARNED }, Loaded::Ok)); m.pass(6000); assert_eq!(notes(&mut m), told);
    }
    /// The notebook's own display is changed by Magic Utilities or by Windows. With the lid closed only the other monitor is left, and that is ours.
    #[test] fn brightness_keys_change_one_display() {
        let mut m = Bench::full(); m.world.built_in = true; m.devices(WITH); assert_eq!(m.readers(), [tell(true)]);
        m.world.built_in = false; m.event(Event::Monitors); assert_eq!(m.did(), [Bright(BrightMsg::Forget), Media(true)]); m.world.built_in = true; m.event(Event::Monitors); assert_eq!(m.did(), [Bright(BrightMsg::Forget), Media(false)]);
        m.event(Event::Unlocked); assert_eq!(m.readers(), []);
    }
    #[test] fn the_menu_shows_what_can_be_changed() {
        let mut m = Bench::full(); assert_eq!(m.menu_shows(), (true, Some(false), None)); m.chosen(MenuChoice::FunctionKeys, true, false); assert_eq!(m.menu_shows().1, Some(true));
        m.devices(WITH); assert_eq!(m.menu_shows().1, None, "the driver decides"); m.says(WINDOW, ToEngine::SetConfig(Config { driver_integration: DriverIntegration::Off, ..LEARNED })); assert_eq!(m.menu_shows().1, Some(false)); m.says(WINDOW, ToEngine::SetConfig(Config { driver_integration: DriverIntegration::MagicUtilities, ..LEARNED })); assert_eq!(m.menu_shows().1, None);
        let level = Some(Battery { percent: 86, charging: None, source: BatterySource::Keyboard, at: Clock::now().now }); m.says(AGENT, ToEngine::Battery(level)); assert_eq!(m.menu_shows().2.unwrap(), "Keyboard battery: 86%"); m.switched_by_hook(); assert!(!m.menu_shows().0);
    }
    #[test] fn brightness_keys_only_while_on_and_unlocked() {
        let mut m = Bench::full(); m.devices(WITH); m.did();
        m.switched_by_hook(); assert_eq!(m.readers(), [Media(false)]); m.event(Event::Locked); m.event(Event::Unlocked); assert_eq!(m.readers(), []); m.switched_by_hook(); assert_eq!(m.readers(), [Media(true)]);
        m.event(Event::Locked); assert_eq!(m.readers(), [Media(false)]); m.event(Event::Unlocked); assert_eq!(m.readers(), [Media(true)]);
        let mut m = Bench::cold(); m.world.keyboards = WITH; m.world.user = true; m.pass(500); m.hear(MainMsg::Loaded(LEARNED, Loaded::Ok)); assert_eq!(m.readers(), [Media(true)]); m.agent_comes(AGENT); assert_eq!(m.readers(), [tell(true)]);
    }
    #[test] fn a_new_agent_starts_from_nothing() {
        let mut m = Bench::warm(); m.devices(WITH); m.says(AGENT, ToEngine::Battery(level(BatterySource::Keyboard))); m.did();
        m.pipe(AGENT, What::Closed); assert_eq!(m.readers(), [Level(None)]); m.agent_comes(7); assert_eq!(m.readers(), [Say(7, FromEngine::Battery { log: true })]);
    }
    #[test] fn a_change_without_a_word_is_noticed_within_a_minute() {
        let mut m = Bench::warm(); m.world.keyboards = WITH; m.pass(61_000); assert_eq!(m.readers(), [Media(true), tell(true)]); m.pass(200_000); assert_eq!(m.readers(), []);
        // At once where the user may be about to look: after unlock, after sleep, and when a settings window opens.
        m.event(Event::Locked); m.world.keyboards = WITHOUT; m.did(); m.event(Event::Unlocked); assert_eq!(m.readers(), [tell(false)]);
        m.world.keyboards = WITH; m.event(Event::Resumed); assert_eq!(m.readers(), []); m.pass(500); assert_eq!(m.readers(), [Media(true), tell(true)]);
        m.window_comes(WINDOW); m.did(); m.world.keyboards = WITHOUT; m.says(WINDOW, ToEngine::GetState); let did = m.did();
        assert_eq!(did[did.len() - 2..], [m.now_says(WINDOW), LookUp { stop: false }]); assert!(m.notes.driver == Driver::None && did.contains(&Media(false)));
        m.world.keyboards = WITH; m.pass(61_000); assert_eq!(m.readers(), [Media(true), tell(true)], "the look every minute goes on");
    }
    #[test] fn only_the_agent_knows_the_battery() {
        let mut m = Bench::full(); let own = level(BatterySource::Keyboard); m.says(WINDOW, ToEngine::Battery(own)); assert_eq!(m.did(), []);
        m.says(AGENT, ToEngine::Problem(Problem::KeyboardBatteryLow(9))); m.says(AGENT, ToEngine::Problem(Problem::KeyboardBatteryLow(255))); assert_eq!(m.did(), [Low(9), Low(100)]);
        m.says(WINDOW, ToEngine::Problem(Problem::KeyboardBatteryLow(9))); assert_eq!(m.did(), []);
    }

    // ---- Commands of the hook ----

    #[test] fn every_command_goes_to_one_place() {
        use Cmd::*;
        let c = chord("ctrl+cmd+f5");
        let agent = |m: FromEngine| To::Main(MainMsg::ToAgent(m));
        let mut table = vec![
            (Toggle, To::Main(MainMsg::Toggle)), (Recorded(c), To::Main(MainMsg::Recorded(c))), (Lock, To::Main(MainMsg::Lock)), (ForceQuit, To::Main(MainMsg::ForceQuit)),
            (EjectDrives, To::Main(MainMsg::Eject)), (PowerDialog, To::Main(MainMsg::Power)), (DisplaysOff, agent(FromEngine::DisplaysOff)), (Sleep, agent(FromEngine::Sleep)),
            (Cycle { back: true }, To::Desk(DeskMsg::Cycle { back: true })), (Cycle { back: false }, To::Desk(DeskMsg::Cycle { back: false })), (CycleEnd, To::Desk(DeskMsg::CycleEnd)),
            (QuitApp, To::Desk(DeskMsg::Quit)), (CloseWindow, To::Desk(DeskMsg::Close)), (Minimize, To::Desk(DeskMsg::Minimize)), (HideApp, To::Desk(DeskMsg::Hide)),
            (Brightness(-4), To::Bright(BrightMsg::Step(-4))), (AppSettings, agent(FromEngine::AppSettings)),
        ];
        for op in [SwitchOp::Open { back: true }, SwitchOp::Step { back: false, repeat: true }, SwitchOp::Quit, SwitchOp::Hide, SwitchOp::Cancel, SwitchOp::Commit] { table.push((Switch(op), To::Desk(DeskMsg::Switch(op)))) }
        for (area, clipboard) in [(false, false), (false, true), (true, false), (true, true)] { table.push((Shot { area, clipboard }, agent(FromEngine::Shot { area, clipboard }))) }
        for k in [OverlayKey::SpaceDown, OverlayKey::SpaceUp, OverlayKey::Esc] { table.push((Overlay(k), agent(FromEngine::Overlay(k)))) }
        for op in [QuickLookOp::Toggle, QuickLookOp::Close, QuickLookOp::SelectionMayHaveMoved] { table.push((QuickLook(op), agent(FromEngine::QuickLook(op)))) }
        for (cmd, to) in table { assert_eq!(format!("{:?}", route(cmd)), format!("{to:?}")) }
    }
    #[test] fn commands_that_reach_main_do_one_thing() {
        let mut m = Bench::warm();
        for f in [FromEngine::AppSettings, FromEngine::DisplaysOff, FromEngine::Sleep, FromEngine::Overlay(OverlayKey::Esc), FromEngine::QuickLook(QuickLookOp::Toggle), FromEngine::Shot { area: false, clipboard: true }] { m.hear(MainMsg::ToAgent(f)); assert_eq!(m.did(), [Say(AGENT, f)]) }
        for (x, h) in [(MainMsg::ForceQuit, Helper::ForceQuit), (MainMsg::Eject, Helper::Eject), (MainMsg::Power, Helper::Power)] { m.hear(x); assert_eq!(m.did(), [Start(h)]) }
        // Without the agent they do nothing. They must not be kept for later: a PC that goes to sleep by itself is worse than a key that does nothing.
        m.pipe(AGENT, What::Closed); m.did(); for f in [FromEngine::DisplaysOff, FromEngine::Sleep] { m.hear(MainMsg::ToAgent(f)); assert_eq!(m.did(), []) } m.agent_comes(9); assert!(!m.did().iter().any(|d| matches!(d, Say(_, FromEngine::DisplaysOff | FromEngine::Sleep)))); let mut m = Bench::warm();
        m.hear(MainMsg::Lock); assert_eq!(m.did(), [Lock]);
        m.hear(MainMsg::Recorded(chord("ctrl+cmd+f5"))); assert_eq!(m.did(), [], "nobody asked");
        m.hear(MainMsg::Brightness(Shown { monitor: Rect { left: 0, top: 0, right: 1, bottom: 1 }, dpi: 96, level: None })); assert_eq!(m.did(), [Indicator]);
        m.hear(MainMsg::Toggle); assert_eq!(m.did(), CLOSE_ALL, "off and on again");
    }

    /// From the key to whoever does the work, with the real shortcut table and the real `Main`.
    #[test] fn every_shortcut_of_ours_arrives() {
        use mbw_core::context::{AppKind, Env, Place};
        use mbw_core::engine::{Engine, Out};
        use mbw_core::key::{KeyEvent, Vk};
        struct Here { app: AppKind, place: Place, down: Vec<Vk> }
        impl Env for Here {
            fn place(&mut self) -> Place { self.place } fn app(&mut self) -> AppKind { self.app } fn focus_id(&mut self) -> u64 { 1 }
            fn sys_down(&self, k: Vk) -> bool { self.down.contains(&k) } fn caps_lock(&self) -> bool { false } fn overlay_active(&self) -> bool { false } fn quick_look_open(&self) -> bool { false } fn recording(&self) -> bool { false }
            fn refuses_clicks(&mut self) -> bool { false } fn drag_distance(&self) -> (i32, i32) { (4, 4) } fn dragging(&mut self) -> bool { false } fn sheet(&mut self) -> bool { false }
        }
        // All down in this order, and up again the other way round.
        let type_keys = |keys: &[Vk], driver, app, place| {
            let rules = mbw_core::rules::Rules::new(&Config::default(), true, driver, true);
            let (mut e, mut here, mut cmds, mut time) = (Engine::new(rules), Here { app, place, down: vec![] }, vec![], 0);
            for (k, down) in keys.iter().map(|k| (*k, true)).chain(keys.iter().rev().map(|k| (*k, false))) {
                let mut out = Out::default(); time += 10;
                let v = e.on_key(KeyEvent { vk: k, scan: 0, extended: k == vk::INSERT, down, time_ms: time, at_us: time as u64 * 1000 }, &mut here, &mut out);
                if v == mbw_core::engine::Verdict::Pass { if down { here.down.push(k) } else { here.down.retain(|d| *d != k) } }
                cmds.extend(out.cmds());
            }
            let mut m = Bench::warm();
            for c in cmds { match route(c) { To::Main(x) => m.hear(x), To::Desk(x) => m.world.did.push(Desk(x)), To::Bright(x) => m.world.did.push(Bright(x)) } }
            m.did()
        };
        let with_mods = |mods: Mods, key| [(Mods::CTRL, vk::LCTRL), (Mods::OPT, vk::LALT), (Mods::SHIFT, vk::LSHIFT), (Mods::CMD, vk::LWIN)].into_iter().filter(|m| mods.has(m.0)).map(|m| m.1).chain([key]).collect::<Vec<Vk>>();
        let press = |keys: &str, app, place| { let c = chord(keys); type_keys(&with_mods(c.mods, c.key), Driver::None, app, place) };
        let shot = |area, clipboard| vec![Say(AGENT, FromEngine::Shot { area, clipboard })];
        let switch = |back| vec![Desk(DeskMsg::Switch(SwitchOp::Open { back })), Desk(DeskMsg::Switch(SwitchOp::Commit))];
        let cycle = |back| vec![Desk(DeskMsg::Cycle { back }), Desk(DeskMsg::CycleEnd)];
        for (keys, want) in [
            ("cmd+tab", switch(false)), ("shift+cmd+tab", switch(true)), ("cmd+`", cycle(false)), ("shift+cmd+`", cycle(true)),
            ("cmd+q", vec![Desk(DeskMsg::Quit)]), ("cmd+w", vec![Desk(DeskMsg::Close)]), ("cmd+m", vec![Desk(DeskMsg::Minimize)]), ("cmd+h", vec![Desk(DeskMsg::Hide)]),
            ("ctrl+cmd+q", vec![Lock]), ("option+cmd+esc", vec![Start(Helper::ForceQuit)]),
            ("shift+cmd+3", shot(false, true)), ("shift+cmd+4", shot(true, true)), ("ctrl+shift+cmd+3", shot(false, true)), ("ctrl+shift+cmd+4", shot(true, true)), ("option+shift+cmd+4", shot(true, true)),
            ("f1", vec![Bright(BrightMsg::Step(-4))]), ("f2", vec![Bright(BrightMsg::Step(4))]), ("option+shift+f1", vec![Bright(BrightMsg::Step(-1))]), ("option+shift+f2", vec![Bright(BrightMsg::Step(1))]),
            ("ctrl+option+cmd+esc", CLOSE_ALL.to_vec()),
        ] {
            // Nothing of this depends on the program, not even on a terminal. Only cmd+W does.
            for app in [AppKind::Normal, AppKind::WindowsTerminal, AppKind::Console, AppKind::Claude, AppKind::OwnKeys] {
                if keys == "cmd+w" && matches!(app, AppKind::WindowsTerminal | AppKind::Claude) { continue }
                assert_eq!(press(keys, app, Place::Other), want, "{keys} in {app:?}");
            }
        }
        for place in [Place::Items, Place::Desktop] { assert_eq!(press("space", AppKind::Explorer, place), [Say(AGENT, FromEngine::QuickLook(QuickLookOp::Toggle))]) }
        for app in [AppKind::Explorer, AppKind::Firefox] { assert_eq!(press("cmd+comma", app, Place::Other), [Say(AGENT, FromEngine::AppSettings)]) } assert_eq!(press("cmd+comma", AppKind::Chromium, Place::Other), []);
        // Eject arrives as Insert, and only from Magic Utilities.
        for (mods, want) in [(Mods::NONE, Start(Helper::Eject)), (Mods::CTRL, Start(Helper::Power)), (Mods::CTRL.or(Mods::SHIFT), Say(AGENT, FromEngine::DisplaysOff)), (Mods::OPT.or(Mods::CMD), Say(AGENT, FromEngine::Sleep))] {
            for app in [AppKind::Normal, AppKind::WindowsTerminal, AppKind::Explorer, AppKind::OwnKeys] { let keys = with_mods(mods, vk::INSERT); assert_eq!((type_keys(&keys, Driver::MagicUtilities, app, Place::Other), type_keys(&keys, Driver::None, app, Place::Other)), (vec![want], vec![]), "{mods:?} in {app:?}"); }
        }
    }

    // ---- Start and end ----

    #[test] fn waits_for_explorer_with_a_plain_keyboard() {
        let mut m = Bench::cold(); assert_eq!(m.shared.main_beat_ms.load(Relaxed), 1000);
        m.event(Event::Hotkey); m.event(Event::Resumed); m.event(Event::Unlocked); m.event(Event::Devices);
        m.pass(60_000); assert_eq!(m.did(), []); assert!(m.shared.main_beat_ms.load(Relaxed) >= 60_000);
        m.world.user = true; m.pass(500); assert_eq!(m.did(), []);
        m.hear(MainMsg::Loaded(LEARNED, Loaded::Ok));
        assert_eq!(m.did(), [Hotkey, Begin { agent: false, watch: false }, Start(Helper::Agent)]);
        m.agent_comes(AGENT); assert_eq!(m.did(), [Rules { agent: true, watch: false }]); assert_eq!(m.config, LEARNED);
        m.pass(3_000); assert_eq!(m.did(), []);
    }
    #[test] fn a_file_that_cannot_be_read_does_not_stop_the_start() {
        let mut m = Bench::cold(); m.world.user = true; m.pass(500 + LOAD_MS); assert_eq!(m.did(), [Hotkey, Begin { agent: false, watch: false }, Start(Helper::Agent)]);
        assert!(m.notes.not_saved); m.change(LEARNED); assert!(!m.did().iter().any(|d| matches!(d, Save(_))));
        m.hear(MainMsg::Loaded(Config { finder_keys: false, ..PLAIN }, Loaded::Ok)); assert!(!m.config.finder_keys && !m.notes.not_saved); assert_eq!(m.did(), [Rules { agent: false, watch: false }]);
    }
    #[test] fn how_the_file_was_found_is_told() {
        for (how, damaged, not_saved) in [(Loaded::Ok, false, false), (Loaded::Fresh, false, false), (Loaded::Damaged(ConfigError::TooBig), true, false), (Loaded::Newer, false, true)] {
            let mut m = Bench::cold(); m.hear(MainMsg::Loaded(PLAIN, how)); assert_eq!((m.notes.config_was_damaged, m.notes.not_saved), (damaged, not_saved)); m.did();
            m.change(LEARNED); assert_eq!(m.did().contains(&Save(LEARNED)), !not_saved);
        }
    }
    #[test] fn the_first_start_shows_the_settings() {
        for how in [Loaded::Fresh, Loaded::Ok, Loaded::Damaged(ConfigError::TooBig), Loaded::Newer] { let mut m = Bench::cold(); m.hear(MainMsg::Loaded(PLAIN, how)); assert_eq!(m.did().contains(&Start(Helper::Settings)), how == Loaded::Fresh, "{how:?}") }
    }
    #[test] fn a_start_that_fails_ends_with_its_code() {
        let mut m = Bench::cold(); m.world.begins = Err(exit::STARTED_ELSEWHERE); m.hear(MainMsg::Loaded(PLAIN, Loaded::Ok));
        assert_eq!(m.did(), [Hotkey, Begin { agent: false, watch: false }, Quit(exit::STARTED_ELSEWHERE)]);
        m.pass(5000); m.hear(MainMsg::Lock); m.event(Event::Leave); m.window_comes(5); assert_eq!(m.did(), [], "nothing after the end");
    }
    #[test] fn leaves_with_the_guard_and_at_sign_out() {
        let mut m = Bench::warm(); assert_eq!(m.shared.leaving.load(Relaxed), 0); m.hear(MainMsg::GuardGone); assert_eq!(m.did(), [Quit(exit::QUIT)]); assert_eq!(m.shared.leaving.load(Relaxed), 1, "the guard starts no new engine");
        let mut m = Bench::warm(); m.event(Event::Leave); assert_eq!(m.did(), [Quit(exit::QUIT)]);
        let mut m = Bench::cold(); m.event(Event::Leave); assert_eq!(m.did(), [Quit(exit::QUIT)]);
    }
    #[test] fn a_new_engine_goes_on_switched_off() {
        let mut m = Bench::cold(); m.shared.enabled.store(0, Relaxed); let mut m = { m.on = false; m };
        m.hear(MainMsg::Loaded(PLAIN, Loaded::Ok)); m.pass(1000); assert!(!m.on && !m.did().contains(&Icon(true)));
    }

    // ---- On and off ----

    #[test] fn the_hook_has_switched() {
        let mut m = Bench::full();
        m.says(AGENT, ToEngine::OverlayActive(true)); m.says(AGENT, ToEngine::QuickLookOpen(true)); m.says(WINDOW, ToEngine::RecordChord); assert_eq!(m.lent(), (true, true, true)); m.did();
        m.switched_by_hook(); let off = m.now_says(WINDOW); assert!(matches!(off, Say(_, FromEngine::State(State { enabled: false, .. }))));
        assert_eq!(m.did(), [Icon(false), CLOSE_ALL[0], CLOSE_ALL[1], Say(WINDOW, FromEngine::Recorded(None)), off]); assert_eq!(m.lent(), (false, false, false));
        // Reports that were on their way lend nothing any more.
        m.says(AGENT, ToEngine::OverlayActive(true)); m.says(AGENT, ToEngine::QuickLookOpen(true)); assert_eq!(m.lent(), (false, false, false));
        m.switched_by_hook(); assert_eq!(m.did(), [Icon(true), m.now_says(WINDOW)]);
        m.says(AGENT, ToEngine::OverlayActive(true)); assert_eq!(m.lent(), (true, false, false));
    }
    #[test] fn a_lost_message_is_noticed() {
        let mut m = Bench::warm(); m.shared.enabled.store(0, Relaxed); m.pass(1000); assert_eq!(m.did(), [Icon(false), CLOSE_ALL[0], CLOSE_ALL[1]]);
    }
    #[test] fn a_click_on_the_icon_switches() {
        let mut m = Bench::full(); m.event(Event::Tray(TrayEvent::Toggle)); assert_eq!(m.did(), [Enable { on: false, by_hotkey: false }]);
        m.pass(20); assert_eq!(m.did(), [Icon(false), CLOSE_ALL[0], CLOSE_ALL[1], m.now_says(WINDOW)]);
        m.pass(5000 - 20); assert_eq!(m.did(), []);
        // Two clicks before the hook thread has done anything.
        m.world.obeys = false; m.event(Event::Tray(TrayEvent::Toggle)); m.event(Event::Tray(TrayEvent::Toggle)); assert_eq!(m.did(), [Enable { on: true, by_hotkey: false }, Enable { on: false, by_hotkey: false }]);
        m.pass(600); assert_eq!(m.did(), [m.now_says(WINDOW)]);
    }
    #[test] fn a_stuck_hook_thread_costs_the_process() {
        for (on, clicks) in [(false, 1), (true, 2)] {
            let mut m = Bench::warm(); m.world.obeys = false; if clicks == 2 { m.shared.enabled.store(0, Relaxed); m.pass(1000); m.did(); }
            m.event(Event::Tray(TrayEvent::Toggle)); m.did(); m.pass(480); assert_eq!(m.did(), [], "it has 500 ms");
            m.pass(40); assert_eq!(m.did(), [Restart]); assert_eq!(m.shared.enabled.load(Relaxed), on as u32);
            m.pass(5000); assert_eq!(m.did(), []);
        }
        // A thread that is gone needs no waiting, whatever it was told.
        let gone: [fn(&mut Bench); 3] = [|m| m.event(Event::Tray(TrayEvent::Toggle)), |m| m.event(Event::Unlocked), |m| m.change(PLAIN)];
        for (i, f) in gone.into_iter().enumerate() { let mut m = Bench::warm(); m.world.takes = false; f(&mut m); assert_eq!(m.did()[0], Restart); assert_eq!(m.shared.enabled.load(Relaxed), (i != 0) as u32) }
    }
    #[test] fn a_late_hook_thread_is_no_stuck_one() {
        let mut m = Bench::warm(); m.world.obeys = false; m.event(Event::Tray(TrayEvent::Toggle)); m.pass(300); m.shared.enabled.store(0, Relaxed); m.pass(20); m.did(); m.pass(3000); assert_eq!(m.did(), []);
    }
    #[test] fn a_click_and_the_shortcut_at_the_same_time() {
        // The hook thread did what the click wanted, and then the shortcut switched back. It is not stuck.
        let mut m = Bench::warm(); m.event(Event::Tray(TrayEvent::Toggle)); m.switched_by_hook(); m.pass(3000); assert!(m.on && !m.did().contains(&Restart));
        // The other way round: the shortcut first, and the click's message is handled late.
        let mut m = Bench::warm(); m.world.obeys = false; m.event(Event::Tray(TrayEvent::Toggle)); m.shared.enabled.store(0, Relaxed); m.hear(MainMsg::Toggle); m.shared.enabled.store(1, Relaxed); m.pass(20); assert!(m.on); m.pass(3000); assert!(!m.did().contains(&Restart));
    }
    #[test] fn windows_own_hotkey() {
        let mut m = Bench::warm(); m.event(Event::Hotkey); assert_eq!(m.did(), [Enable { on: false, by_hotkey: true }]); m.pass(20); m.did();
        m.event(Event::Hotkey); assert_eq!(m.did(), [Enable { on: true, by_hotkey: true }]); m.pass(1000); m.did();
        // The same press, handled by the hook.
        m.switched_by_hook(); m.did(); m.pass(299); m.event(Event::Hotkey); assert_eq!(m.did(), []);
        m.pass(1); m.event(Event::Hotkey); assert_eq!(m.did(), [Enable { on: true, by_hotkey: true }]); m.pass(1000); m.did();
        // The same press, and the hook's message comes after Windows'.
        m.shared.enabled.store(0, Relaxed); m.event(Event::Hotkey); assert_eq!(m.did(), [Icon(false), CLOSE_ALL[0], CLOSE_ALL[1]]); m.hear(MainMsg::Toggle); assert!(!m.on && !m.did().iter().any(|d| matches!(d, Enable { .. })));
    }

    // ---- Tray menu ----

    #[test] fn the_menu() {
        let mut m = Bench::full(); m.event(Event::Tray(TrayEvent::Menu { x: -5, y: 9 })); assert_eq!(m.did(), [Menu(-5, 9)]);
        m.chosen(MenuChoice::Settings, true, false); assert_eq!(m.did(), [Start(Helper::Settings)]);
        let c = Config { top_row: TopRow::Function, ..LEARNED }; m.chosen(MenuChoice::FunctionKeys, true, false); assert_eq!(m.did(), [Rules { agent: true, watch: false }, Save(c), m.now_says(WINDOW)]);
        m.chosen(MenuChoice::FunctionKeys, true, true); assert_eq!(m.config, LEARNED); m.did();
        m.chosen(MenuChoice::Toggle, true, false); assert_eq!(m.did(), [Enable { on: false, by_hotkey: false }]);
        m.pass(20); m.did(); m.chosen(MenuChoice::Toggle, true, false); assert_eq!(m.did(), [Enable { on: false, by_hotkey: false }], "switched by the shortcut while the menu was open");
        m.chosen(MenuChoice::Quit, true, false); assert_eq!(m.did(), [Quit(exit::QUIT)]);
    }
    #[test] fn a_window_waits_for_explorer() {
        let mut m = Bench::warm(); m.world.explorer = false; m.hear(MainMsg::ForceQuit); m.pass(1000); m.world.explorer = true; m.pass(500); assert_eq!(m.did(), [Start(Helper::ForceQuit); 4]); m.pass(5000); assert_eq!(m.did(), []);
        m.world.explorer = false; m.chosen(MenuChoice::Settings, true, false); m.hear(MainMsg::ForceQuit); m.hear(MainMsg::ForceQuit); m.pass(20_000);
        let did = m.did(); assert_eq!(did.iter().filter(|d| **d == Notify(NO_WINDOW)).count(), 2); assert_eq!(did.last(), Some(&Notify(NO_WINDOW)));
    }

    // ---- Lock, sleep, devices ----

    #[test] fn locking() {
        let mut m = Bench::warm(); m.hear(MainMsg::Lock); m.pass(1000); m.event(Event::Locked); assert_eq!(m.did(), [Lock, CLOSE_ALL[0], CLOSE_ALL[1]]); m.pass(5000); assert_eq!(m.did(), []);
        m.says(AGENT, ToEngine::OverlayActive(true)); assert_eq!(m.lent(), (false, false, false)); m.says(AGENT, ToEngine::OverlayActive(false));
        m.event(Event::Unlocked); assert_eq!(m.did(), [Blind]); m.says(AGENT, ToEngine::OverlayActive(true)); assert!(m.lent().0);
        let mut m = Bench::warm(); m.hear(MainMsg::Lock); m.pass(2000); assert_eq!(m.did(), [Lock, Notify(NOT_LOCKED)]); m.pass(5000); assert_eq!(m.did(), []);
        let mut m = Bench::warm(); m.world.locks = false; m.hear(MainMsg::Lock); m.pass(5000); assert_eq!(m.did(), [Lock, Notify(NOT_LOCKED)]);
        // Who cannot hear it cannot complain.
        let mut m = Bench::warm(); m.world.sessions = false; m.hear(MainMsg::Lock); m.pass(5000); assert_eq!(m.did(), [Lock]);
    }
    #[test] fn sleep_sessions_and_monitors() {
        let mut m = Bench::warm();
        for (e, want) in [(Event::Resumed, &[Blind, Bright(BrightMsg::Forget)][..]), (Event::Session, &[Blind]), (Event::Monitors, &[Bright(BrightMsg::Forget)])] { m.event(e); assert_eq!(m.did(), want, "{e:?}") }
    }
    #[test] fn keyboards_come_and_go() {
        let mut m = Bench::full(); m.world.keyboards = Keyboards::default();
        m.event(Event::KeyboardRemoved); assert_eq!(m.did(), [Blind]); m.pass(400); m.event(Event::Devices); m.pass(400); assert_eq!(m.did(), [], "wait for 500 ms of quiet");
        m.pass(100); assert!(!m.notes.apple_keyboard); assert_eq!(m.did(), [Bright(BrightMsg::Forget), Rules { agent: true, watch: false }, m.now_says(WINDOW)]);
        m.event(Event::Devices); m.pass(500); assert_eq!(m.did(), [Bright(BrightMsg::Forget)], "something else");
    }
    /// Each choice in the dropdown, and the driver that comes or goes, reaches the hook at once and without a restart. Settings hears what was found, not what was
    /// decided, because the line below the dropdown needs both.
    #[test] fn the_dropdown_and_the_driver_reach_the_hook() {
        use mbw_core::{driver::DriverChords::{self, Act, LeaveToWindows, Typed}, rules::Row}; use DriverIntegration::{Auto, MagicUtilities, Off};
        let mut m = Bench::full(); let mut found = Driver::None;
        for (choice, driver, row, chords) in [
            (Auto, Driver::MagicUtilities, Row::Function, Act), (Off, Driver::MagicUtilities, Row::Media, LeaveToWindows), (Off, Driver::None, Row::Media, Typed), (MagicUtilities, Driver::None, Row::Function, Act),
            (Auto, Driver::None, Row::Media, Typed), (Auto, Driver::KeyMagic2, Row::DriverOwned, Typed), (Auto, Driver::MagicUtilities, Row::Function, Act), (Auto, Driver::None, Row::Media, Typed),
        ] {
            let sent = |m: &mut Bench| m.did().iter().filter(|d| matches!(d, Rules { .. })).count(); let is = |m: &Bench| -> (Row, DriverChords) { let r = m.rules(); (r.row, r.chords) };
            if choice != m.config.driver_integration { m.says(WINDOW, ToEngine::SetConfig(Config { driver_integration: choice, ..LEARNED })); assert_eq!(sent(&mut m), 1, "{choice:?}"); }
            if driver != found { found = driver; m.world.keyboards = Keyboards { apple: true, driver }; m.event(Event::Devices); m.pass(500); assert_eq!(sent(&mut m), 1, "{driver:?}"); }
            assert_eq!((is(&m), m.notes.driver), ((row, chords), driver), "{choice:?} {driver:?}");
        }
    }

    // ---- Agent ----

    #[test] fn lends_keys_only_while_it_is_told_to() {
        let mut m = Bench::warm();
        for (open, closed, lent) in [(ToEngine::OverlayActive(true), ToEngine::OverlayActive(false), (true, false, false)), (ToEngine::QuickLookOpen(true), ToEngine::QuickLookOpen(false), (false, true, false))] {
            for _ in 0..10 { m.says(AGENT, open); assert_eq!(m.lent(), lent); m.pass(1000) } // an agent that reports every second is never ended
            m.says(AGENT, closed); assert_eq!(m.lent(), (false, false, false)); m.pass(10_000); assert_eq!(m.did(), []);
        }
    }
    #[test] fn an_agent_that_falls_silent_is_replaced() {
        for open in [ToEngine::OverlayActive(true), ToEngine::QuickLookOpen(true)] {
            let mut m = Bench::warm(); m.says(AGENT, open); m.pass(3900); assert_eq!(m.did(), []); m.pass(100);
            assert_eq!(m.did(), [EndAgent, HangUp(AGENT), Rules { agent: false, watch: false }, Start(Helper::Agent)]); assert_eq!(m.lent(), (false, false, false));
            m.pipe(AGENT, What::Closed); assert_eq!(m.did(), [], "one end counts once");
            m.agent_comes(9); assert_eq!(m.did(), [Rules { agent: true, watch: false }]); m.hear(MainMsg::ToAgent(FromEngine::AppSettings)); assert_eq!(m.did(), [Say(9, FromEngine::AppSettings)]);
        }
    }
    #[test] fn we_were_asleep_ourselves() {
        let mut m = Bench::warm(); m.says(AGENT, ToEngine::OverlayActive(true));
        m.world.now += 6000; m.tick(); assert_eq!(m.did(), [], "its reports are still in the mailbox"); m.says(AGENT, ToEngine::OverlayActive(true)); m.pass(3900); assert_eq!(m.did(), []);
        m.world.now += 6000; m.tick(); m.pass(1000); assert_eq!(m.did()[0], EndAgent, "no, they were not");
    }
    #[test] fn a_screenshot_needs_an_answer() {
        let area = MainMsg::ToAgent; let ask = FromEngine::Shot { area: true, clipboard: false };
        let mut m = Bench::warm(); m.modes.overlay.set(2000); m.hear(area(ask)); assert_eq!(m.did(), [Say(AGENT, ask)]); assert!(m.lent().0); m.pass(4990); assert_eq!(m.did(), []); m.pass(10); assert_eq!(m.did()[0], EndAgent);
        for answer in [ToEngine::OverlayActive(false), ToEngine::Problem(Problem::CaptureFailed)] { let mut m = Bench::warm(); m.modes.overlay.set(2000); m.hear(area(ask)); m.says(AGENT, answer); assert!(!m.lent().0); m.did(); m.pass(9000); assert_eq!(m.did(), [], "{answer:?}") }
        // Nobody is there to open an overlay, so Space and Esc go back at once.
        let mut m = Bench::warm(); m.pipe(AGENT, What::Closed); m.did(); m.modes.overlay.set(2000); m.hear(area(ask)); assert_eq!((m.did(), m.lent().0), (vec![], false));
    }
    #[test] fn problems_are_told() {
        let mut m = Bench::warm(); for p in [Problem::ScreenshotNotSaved, Problem::ClipboardBusy, Problem::CaptureFailed] { m.says(AGENT, ToEngine::Problem(p)); assert_eq!(m.did(), [Notify(in_words(p))]); assert!(in_words(p).encode_utf16().count() < 256) }
        // One picture is being saved while the next overlay is open.
        m.says(AGENT, ToEngine::OverlayActive(true)); m.says(AGENT, ToEngine::Problem(Problem::ScreenshotNotSaved)); assert!(m.lent().0);
    }
    #[test] fn three_restarts_a_minute() {
        let lost: [fn(&mut Bench); 3] = [|m| { m.world.lives = false; m.pass(1000) }, |m| { let id = m.agent.conn.unwrap_or(50); m.agent_comes(id); m.did(); m.pipe(id, What::Closed) }, |m| m.pass(AGENT_STARTS_MS)];
        for (i, f) in lost.into_iter().enumerate() {
            let mut m = Bench::warm(); if i == 2 { m.world.lives = false; m.pass(1000); m.did(); m.pass(50_000); m.did(); m.agent.restarts.clear() }
            let quick = i != 2; // 20 s each: never four in a minute
            for n in 0..3 { f(&mut m); let did = m.did(); assert!(did.contains(&EndAgent) && did.contains(&Rules { agent: false, watch: false }) && did.last() == Some(&Start(Helper::Agent)), "{i} {n} {did:?}") }
            f(&mut m); let did = m.did(); assert_eq!(did.last(), Some(&if quick { Notify(NO_AGENT) } else { Start(Helper::Agent) }));
            if quick { m.pass(120_000); assert_eq!(m.did(), []); assert!(!m.rules().quick_look && !m.rules().screenshots) }
        }
        let mut m = Bench::warm(); for _ in 0..20 { m.world.lives = false; m.pass(1000); m.agent_comes(7); assert!(m.did().contains(&Start(Helper::Agent))); m.pass(30_000) } // now and then is fine
    }
    #[test] fn no_explorer_is_not_the_agents_fault() {
        let mut m = Bench::warm(); m.world.explorer = false; m.world.lives = false; m.pass(31_000); let did = m.did(); assert!(did.iter().filter(|d| **d == Start(Helper::Agent)).count() > 10 && !did.contains(&Notify(NO_AGENT)));
        m.world.explorer = true; m.pass(2000); m.did(); m.agent_comes(8); assert_eq!(m.did(), [Rules { agent: true, watch: false }]);
    }

    // ---- Pipe ----

    const ALL: [ToEngine; 13] = [
        ToEngine::GetState, ToEngine::SetEnabled(false), ToEngine::SetConfig(PLAIN), ToEngine::RecordChord, ToEngine::CancelRecord, ToEngine::DisableStartAtLogin, ToEngine::Quit,
        ToEngine::OverlayActive(true), ToEngine::QuickLookOpen(true), ToEngine::Problem(Problem::ClipboardBusy),
        ToEngine::Hello { build: BUILD, role: Role::Settings }, ToEngine::Hello { build: BUILD, role: Role::Agent }, ToEngine::Hello { build: 1, role: Role::Settings },
    ];
    #[test] fn everybody_says_only_what_is_theirs() {
        let is_hello = |m| matches!(m, ToEngine::Hello { .. });
        for msg in ALL {
            // Before `Hello`.
            let mut m = Bench::warm(); m.pipe(5, What::Open { pid: 5 }); m.says(5, msg);
            let want = match msg { ToEngine::Hello { build: 1, .. } => vec![Say(5, FromEngine::WrongBuild { running: BUILD })], ToEngine::Hello { role: Role::Settings, .. } => vec![], _ => vec![HangUp(5)] };
            assert_eq!(m.did(), want, "new: {msg:?}"); assert_eq!(m.lent(), (false, false, false));
            // Another version.
            let mut m = Bench::warm(); m.pipe(5, What::Open { pid: 5 }); m.says(5, ToEngine::Hello { build: BUILD + 1, role: Role::Settings }); m.did(); m.says(5, msg);
            assert_eq!(m.did(), if msg == ToEngine::Quit { vec![Quit(0)] } else if is_hello(msg) { vec![HangUp(5)] } else { vec![] }, "other build: {msg:?}"); assert_eq!((m.config, m.lent()), (LEARNED, (false, false, false)));
            // The settings window.
            let mut m = Bench::full(); m.says(WINDOW, msg); let lent = m.lent();
            assert_eq!((lent.0, lent.1, lent.2), (false, false, msg == ToEngine::RecordChord), "settings: {msg:?}");
            let want = match msg {
                ToEngine::GetState => vec![LookUp { stop: false }], ToEngine::DisableStartAtLogin => vec![LookUp { stop: true }], ToEngine::SetEnabled(_) => vec![Enable { on: false, by_hotkey: false }],
                ToEngine::SetConfig(_) => vec![Rules { agent: true, watch: false }, Save(PLAIN), m.now_says(WINDOW)], ToEngine::Quit => vec![Quit(0)], ToEngine::Hello { .. } => vec![HangUp(WINDOW)], _ => vec![],
            };
            assert_eq!(m.did(), want, "settings: {msg:?}");
            // The agent.
            let mut m = Bench::warm(); m.says(AGENT, msg);
            assert_eq!(m.lent(), (msg == ToEngine::OverlayActive(true), msg == ToEngine::QuickLookOpen(true), false), "agent: {msg:?}");
            assert_eq!(m.did(), if is_hello(msg) { vec![HangUp(AGENT)] } else if let ToEngine::Problem(p) = msg { vec![Notify(in_words(p))] } else { vec![] }, "agent: {msg:?}");
        }
    }
    #[test] fn only_our_own_agent_is_the_agent() {
        let hello = ToEngine::Hello { build: BUILD, role: Role::Agent };
        let mut m = Bench::cold(); m.hear(MainMsg::Loaded(PLAIN, Loaded::Ok)); m.did(); m.pipe(5, What::Open { pid: 5 }); m.says(5, hello); assert_eq!(m.did(), [HangUp(5)]); assert!(m.agent.conn.is_none());
        m.agent_comes(6); assert_eq!(m.agent.conn, Some(6)); m.did(); m.agent_comes(7); assert_eq!((m.did(), m.agent.conn), (vec![HangUp(7)], Some(6)), "one is enough");
        m.pipe(5, What::Closed); m.pipe(7, What::Closed); m.pipe(99, What::Closed); m.says(99, ToEngine::Quit); assert_eq!(m.did(), [HangUp(99)]); assert_eq!(m.conns.len(), 1);
    }

    // ---- Settings window ----

    #[test] fn changes_apply_at_once() {
        let mut m = Bench::full(); m.window_comes(3); let c = Config { quick_look: false, schema: 9, ..LEARNED };
        m.says(WINDOW, ToEngine::SetConfig(c)); let c = Config { quick_look: false, ..LEARNED }; assert_eq!(m.config, c);
        let mut did = m.did(); let said = did.split_off(2); assert_eq!(did, [Rules { agent: true, watch: false }, Save(c)]); assert!(said.len() == 2 && said.contains(&m.now_says(WINDOW)) && said.contains(&m.now_says(3)));
        m.says(WINDOW, ToEngine::SetConfig(c)); assert!(!m.did().iter().any(|d| matches!(d, Save(_) | Rules { .. })), "nothing new");
        m.says(WINDOW, ToEngine::SetConfig(Config { toggle: chord("cmd+c"), ..c })); assert_eq!(m.did(), [Say(WINDOW, FromEngine::Rejected(ConfigError::UnsafeToggle))]); assert_eq!(m.config, c);
        m.hear(MainMsg::Saved(true)); assert_eq!(m.did(), []);
        m.hear(MainMsg::Saved(false)); assert!(m.notes.not_saved); assert_eq!(m.did().len(), 2); m.hear(MainMsg::Saved(true)); assert!(!m.notes.not_saved);
    }
    #[test] fn a_shortcut_that_another_program_has() {
        let mut m = Bench::full(); m.world.hotkey_free = false; let c = Config { toggle: chord("ctrl+cmd+f5"), ..LEARNED };
        m.says(WINDOW, ToEngine::SetConfig(c)); assert_eq!(m.did(), [Hotkey, Rules { agent: true, watch: true }, Save(c), m.now_says(WINDOW)]); assert!(m.notes.toggle_hotkey_taken);
        // The other program has ended. Any change finds out.
        m.world.hotkey_free = true; m.says(WINDOW, ToEngine::SetConfig(Config { quick_look: false, ..c })); assert_eq!(m.did()[..2], [Hotkey, Rules { agent: true, watch: false }]); assert!(!m.notes.toggle_hotkey_taken);
        let mut m = Bench::cold(); m.world.hotkey_free = false; m.hear(MainMsg::Loaded(PLAIN, Loaded::Ok)); assert_eq!(m.did()[..2], [Hotkey, Begin { agent: false, watch: true }]);
    }
    #[test] fn switching_from_the_window_is_answered() {
        let mut m = Bench::full(); m.says(WINDOW, ToEngine::SetEnabled(true)); assert_eq!(m.did(), [m.now_says(WINDOW)]);
        m.says(WINDOW, ToEngine::SetEnabled(false)); m.did(); m.pass(20); assert_eq!(m.did().last(), Some(&m.now_says(WINDOW))); assert!(!m.on);
    }
    #[test] fn the_state_comes_with_fresh_facts() {
        let mut m = Bench::full(); let facts = |n, start_at_login| MainMsg::Facts { n, start_at_login, peek_running: false };
        m.says(WINDOW, ToEngine::GetState); assert_eq!(m.did(), [LookUp { stop: false }]); m.hear(facts(1, true)); assert_eq!(m.did(), [m.now_says(WINDOW)]); assert!(m.notes.start_at_login);
        m.pass(10_000); assert_eq!(m.did(), [], "answered once");
        // An answer that was found before the question is not the answer to it.
        m.says(WINDOW, ToEngine::GetState); m.says(WINDOW, ToEngine::DisableStartAtLogin); m.did(); m.hear(facts(2, true)); assert_eq!(m.did(), []); m.hear(facts(3, false)); assert_eq!(m.did(), [m.now_says(WINDOW)]); assert!(!m.notes.start_at_login);
        // News for the others, too.
        m.window_comes(3); m.says(3, ToEngine::GetState); m.did(); m.hear(facts(4, true)); assert_eq!(m.did().len(), 2);
        // Task Scheduler does not answer.
        m.says(3, ToEngine::GetState); m.did(); m.pass(3900); assert_eq!(m.did(), []); m.pass(100); assert_eq!(m.did(), [m.now_says(3)]);
    }

    // ---- Recording ----

    #[test] fn a_shortcut_is_recorded() {
        let mut m = Bench::full(); let good = chord("ctrl+cmd+f5"); let none = Say(WINDOW, FromEngine::Recorded(None));
        m.says(WINDOW, ToEngine::RecordChord); assert!(m.lent().2); assert_eq!(m.modes.recorder.load(Relaxed), WINDOW_PID); assert_eq!(m.did(), []);
        m.hear(MainMsg::Recorded(chord("cmd+c"))); assert_eq!(m.did(), [Say(WINDOW, FromEngine::Rejected(ConfigError::UnsafeToggle))]); assert!(m.lent().2, "it goes on");
        m.hear(MainMsg::Recorded(good)); assert_eq!(m.did(), [Say(WINDOW, FromEngine::Recorded(Some(good)))]); assert!(!m.lent().2); assert_eq!(m.config, LEARNED, "the window sends it back");
        m.hear(MainMsg::Recorded(good)); m.pass(11_000); assert_eq!(m.did(), [], "one only");
        type End<'a> = (fn(&mut Bench), &'a [Did]);
        let ends: [End; 4] = [
            (|m| m.hear(MainMsg::Recorded(Chord { mods: Mods::NONE, key: vk::ESC })), &[none]), (|m| m.pass(10_000), &[none]), (|m| m.says(WINDOW, ToEngine::CancelRecord), &[]), (|m| m.pipe(WINDOW, What::Closed), &[]),
        ];
        for (i, (f, want)) in ends.into_iter().enumerate() { let mut m = Bench::full(); m.says(WINDOW, ToEngine::RecordChord); f(&mut m); assert_eq!(m.did(), want, "{i}"); assert!(!m.lent().2, "{i}"); m.hear(MainMsg::Recorded(good)); assert_eq!(m.did(), [], "{i}") }
        // Esc with Command and Option held is a shortcut like any other.
        m.says(WINDOW, ToEngine::RecordChord); m.hear(MainMsg::Recorded(PLAIN.toggle)); assert_eq!(m.did(), [Say(WINDOW, FromEngine::Recorded(Some(PLAIN.toggle)))]);
    }
    #[test] fn recording_belongs_to_one_window() {
        let mut m = Bench::full(); m.window_comes(3); m.says(WINDOW, ToEngine::RecordChord); m.says(3, ToEngine::RecordChord); assert_eq!(m.did(), [Say(WINDOW, FromEngine::Recorded(None))]);
        m.says(WINDOW, ToEngine::CancelRecord); m.pipe(WINDOW, What::Closed); assert!(m.lent().2); m.pass(5000); m.says(3, ToEngine::RecordChord); m.did(); m.pass(9000); assert_eq!(m.did(), [], "10 s from the last question");
        m.pass(1000); assert_eq!(m.did(), [Say(3, FromEngine::Recorded(None))]);
        // While off there is no hook that would see the keys.
        m.switched_by_hook(); m.did(); m.says(3, ToEngine::RecordChord); assert_eq!(m.did(), [Say(3, FromEngine::Recorded(None))]); assert!(!m.lent().2);
    }

    // ---- The real world ----

    #[test] fn messages_of_the_main_window() {
        let mut device = DEV_BROADCAST_DEVICEINTERFACE_W { dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32, dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0, dbcc_classguid: KEYBOARDS, ..Default::default() };
        let at = |d: &DEV_BROADCAST_DEVICEINTERFACE_W| std::ptr::from_ref(d) as isize; let gone = DBT_DEVICEREMOVECOMPLETE as usize;
        assert_eq!(meaning(WM_DEVICECHANGE, gone, at(&device)), Some(Event::KeyboardRemoved)); assert_eq!(meaning(WM_DEVICECHANGE, DBT_DEVICEARRIVAL as usize, at(&device)), Some(Event::Devices));
        device.dbcc_classguid = GUID::zeroed(); assert_eq!(meaning(WM_DEVICECHANGE, gone, at(&device)), Some(Event::Devices));
        let volume = DEV_BROADCAST_HDR { dbch_size: size_of::<DEV_BROADCAST_HDR>() as u32, dbch_devicetype: DBT_DEVTYP_VOLUME, dbch_reserved: 0 }; assert_eq!(meaning(WM_DEVICECHANGE, gone, &raw const volume as isize), Some(Event::Devices));
        for (msg, wp, want) in [
            (WM_HOTKEY, 1, Some(Event::Hotkey)), (WM_WTSSESSION_CHANGE, 7, Some(Event::Locked)), (WM_WTSSESSION_CHANGE, 8, Some(Event::Unlocked)), (WM_WTSSESSION_CHANGE, 1, Some(Event::Session)), (WM_WTSSESSION_CHANGE, 3, Some(Event::Session)),
            (WM_POWERBROADCAST, 18, Some(Event::Resumed)), (WM_POWERBROADCAST, 4, None), (WM_DISPLAYCHANGE, 32, Some(Event::Monitors)), (WM_DEVICECHANGE, 7, Some(Event::Devices)), (WM_DEVICECHANGE, gone, Some(Event::Devices)),
            (WM_CLOSE, 0, Some(Event::Leave)), (WM_ENDSESSION, 1, Some(Event::Leave)), (WM_ENDSESSION, 0, None), (WM_QUERYENDSESSION, 0, None), (WM_TIMER, 1, None), (WM_SETTINGCHANGE, 0, None),
        ] { assert_eq!(meaning(msg, wp, 0), want, "{msg} {wp}") }
    }
    #[test] fn only_the_newest_change_is_written_and_the_last_always() {
        let (go, wait) = channel::<()>(); let written: &'static std::sync::Mutex<Vec<Config>> = Box::leak(Box::default());
        let s = Store::with(move |rx| { wait.recv().unwrap(); keep(rx, |c| written.lock().unwrap().push(*c)) }).unwrap();
        let c = |n: u8| Config { toggle: Chord { mods: Mods::CMD, key: mbw_core::key::Vk(n) }, ..PLAIN };
        for n in 0..50 { assert!(s.save(c(n))) }
        go.send(()).unwrap(); drop(s); assert_eq!(*written.lock().unwrap(), [c(49)]);
        // A disk that hangs does not keep us from leaving.
        let start = std::time::Instant::now(); drop(Store::with(|_| std::thread::sleep(Duration::from_secs(20)))); assert!((1..5).contains(&start.elapsed().as_secs()));
    }
    #[test] fn a_panic_leaves_its_place() {
        let read = |s: &Shared| (s.panic_line.load(Relaxed), String::from_utf8(s.panic_file.iter().map(|b| b.load(Relaxed)).filter(|b| *b != 0).collect()).unwrap());
        let s = shared(); remember(s, b"short.rs", 7); assert_eq!(read(s), (7, "short.rs".into())); remember(s, b"C:\\somewhere\\far\\away\\crates\\mbw-app\\src\\engine\\mod.rs", 8); assert_eq!(read(s), (8, r"crates\mbw-app\src\engine\mod.rs".into()));
        // For real, in a process of its own.
        let (handle, s) = mbw_win::shared::create().unwrap();
        let code = std::process::Command::new(std::env::current_exe().unwrap()).args(["engine::tests::panics", "--exact", "--ignored"]).env("MBW_TEST_SHARED", handle.to_string()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap().code();
        let (line, file) = read(s); assert_eq!(code, Some(exit::PANIC)); assert!(line > 0 && file.replace('\\', "/").ends_with("src/engine/mod.rs"), "{line} {file}");
    }
    #[test] #[ignore = "a child of the test above"] fn panics() {
        let Some(s) = std::env::var("MBW_TEST_SHARED").ok().and_then(|h| shared::open(h.parse().unwrap())) else { return };
        end_on_panic(s); panic!("as planned")
    }
    #[test] fn the_end_of_the_guard_is_noticed() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap()).args(["engine::tests::waits", "--exact", "--ignored"]).env("MBW_TEST_WAIT", "1").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let (tx, rx) = channel(); assert!(when_it_ends(child.id(), move || tx.send(()).unwrap()));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err()); drop(child.stdin.take()); rx.recv_timeout(Duration::from_secs(10)).unwrap(); child.wait().unwrap();
        assert!(!when_it_ends(0, || unreachable!())); assert!(!when_it_ends(child.id(), || unreachable!()), "gone already");
    }
    #[test] #[ignore = "a child of the test above"] fn waits() { if std::env::var("MBW_TEST_WAIT").is_ok() { let _ = std::io::stdin().read_line(&mut String::new()); } }
    /// Reads Task Scheduler and the list of processes, and changes nothing.
    #[test] fn one_answer_for_all_questions_that_wait() {
        struct Main { got: Sender<(u32, bool)> }
        impl Handler for Main { type Msg = MainMsg; fn on_msg(&mut self, m: MainMsg) { if let MainMsg::Facts { n, start_at_login, .. } = m { let _ = self.got.send((n, start_at_login)); pump::quit(0) } } }
        let ((ask, questions), (got, answers)) = (channel(), channel()); for n in 1..=5 { ask.send((n, false)).unwrap() } drop(ask);
        std::thread::spawn(move || pump::run("facts test", |_, mail| { std::thread::spawn(move || find_out(questions, mail)); Main { got } }));
        assert_eq!(answers.recv_timeout(Duration::from_secs(20)).unwrap(), (5, false), "the test program does not start at login");
    }

    thread_local! { static STEP: Cell<usize> = const { Cell::new(0) }; }
    /// Every 20 ms on the thread of the menu, also from inside the menu's own loop. Each step waits until it has come true.
    unsafe extern "system" fn walk(_: HWND, _: u32, _: usize, _: u32) {
        let key = |m: &Main<Real>, keys: &[usize]| for k in keys { unsafe { PostMessageW(Some(m.world.w.h()), WM_KEYDOWN, WPARAM(*k), LPARAM(1)).unwrap() } };
        let on_screen = || unsafe { FindWindowW(w!("#32768"), None) }.is_ok();
        let (down, enter, esc) = (0x28, 0x0D, 0x1B);
        let ask = |m: &mut Main<Real>, x| m.event(Event::Tray(TrayEvent::Menu { x, y: 10 }));
        let done = pump::with(|m: &mut Main<Real>| match STEP.get() {
            0 => { unsafe { PostMessageW(Some(m.world.w.h()), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0)).unwrap() }; true }
            1 => { assert!(!m.ending, "Alt+F4"); ask(m, 10); true }
            2 => m.world.menu_open && on_screen() && { m.world.mail.post(MainMsg::Saved(false)); true },
            3 => m.notes.not_saved && m.world.menu_open && { key(m, &[down, down, down, enter]); true }, // mail is handled while the menu is open
            4 => !m.world.menu_open && { assert_eq!(m.wishes.iter().map(|w| w.0).collect::<Vec<_>>(), [Helper::Settings]); ask(m, 20); ask(m, 30); true },
            5 => m.world.menu_open && m.world.menu_at.is_none() && on_screen() && { ask(m, 40); key(m, &[esc]); true },
            6 => m.world.menu_open && m.world.menu_at.is_none() && on_screen() && { m.hear(MainMsg::GuardGone); true }, // open once more, at 40. The end closes it
            _ => false,
        });
        if done == Some(true) { STEP.set(STEP.get() + 1) }
    }
    /// On a desktop that is never shown. No hook, no icon and no other process, because `start` is not called.
    #[test] fn the_menu_does_not_hold_up_the_main_thread() {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            unsafe { SetThreadDesktop(CreateDesktopW(w!("MacButWindows.menu.test"), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap()).unwrap() }
            let code = pump::run("menu test", |w, mail| {
                unsafe { SetTimer(None, 0, 20, Some(walk)); }
                let mut m = Main::new(Real::new(w, mail, shared()), shared(), modes(), false); (m.begun, m.config) = (true, LEARNED); m
            }).unwrap();
            tx.send((code, STEP.get())).unwrap();
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), (exit::QUIT, 7));
    }
}
