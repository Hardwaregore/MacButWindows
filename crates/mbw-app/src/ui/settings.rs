//! The settings window. The engine owns the settings: every change goes to it at once, and its answer decides what the window shows.
use super::{HelpGroup, HelpRow, Limit, Setting, SettingsWindow, Shortcut, Stage};
use mbw_core::config::{Config, ConfigError, OptionChars, TopRow};
use mbw_core::driver::{self, Driver, Integration};
use mbw_core::key::{Chord, Mods};
use mbw_core::proto::{BUILD, FromEngine, Role, State, ToEngine};
use mbw_core::rules;
use mbw_win::battery::{self, Clock};
use mbw_win::launch::{guard_runs, known_folder, own_exe};
use mbw_win::pipe::Client;
use mbw_win::{log, task};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Screenshots};
use windows::core::w;

const TITLE: &str = "MacButWindows Settings";
const SIZE: (f32, f32) = (780., 600.);
const RETRY: Duration = Duration::from_millis(500);
/// 15 seconds.
const TRIES: u32 = 30;
/// After a crash the guard has a new engine running within a second. Until then the page stays as it is.
const QUIET: u32 = 2;
/// A battery level gets older by itself, and the engine says nothing about that.
const AGE: Duration = Duration::from_secs(60);
/// A little longer than the engine waits.
const RECORDING: Duration = Duration::from_secs(11);
const REFUSED: &str = "Use at least two of cmd, ctrl and option, and one that is not taken.";

/// 0 when the window was closed.
pub fn run() -> i32 {
    let Some(_claim) = super::begin(w!("Local\\MacButWindows.settings"), TITLE) else { return 0 };
    let Ok(ui) = SettingsWindow::new() else { mbw_win::launch::message(super::NO_WINDOW); return 1 };
    let (tx, news) = channel();
    let post = Post { tx, ui: ui.as_weak() };
    let _app = App::open(&ui, news, Box::new(Real(post)));
    super::centre(ui.window(), SIZE);
    super::come_to_front(ui.as_weak());
    log::note("settings: open", BUILD.into());
    ui.run().is_err() as i32
}

/// Answers from outside. The number is that of the connection.
enum News { Connected(u32, Box<dyn Engine>), NoEngine(u32), Says(u32, FromEngine), Gone(u32), Installed(bool), Replaced(bool), /** There is nothing left to start. */ Uninstalled, Missing(Folder) }
trait Engine: Send { fn send(&self, m: ToEngine) -> bool; }
impl Engine for Client { fn send(&self, m: ToEngine) -> bool { Client::send(self, &m) } }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Folder { Pictures, Logs }

/// Everything that reaches out of this window. Returns at once; the answer comes as `News`. The tests have their own.
trait Outside {
    fn connect(&self, id: u32);
    fn install(&self);
    /// Ends the other version and starts this one.
    fn replace(&self, other: Option<Box<dyn Engine>>);
    fn start(&self);
    fn open(&self, folder: Folder);
    fn clock(&self) -> Clock;
}

#[derive(Clone)]
struct Post { tx: Sender<News>, ui: slint::Weak<SettingsWindow> }
impl Post {
    fn send(&self, n: News) { if self.tx.send(n).is_ok() { let _ = self.ui.upgrade_in_event_loop(|ui| ui.invoke_news()); } }
}
struct Real(Post);
impl Real {
    fn work(&self, f: impl FnOnce(&Post) + Send + 'static) { let post = self.0.clone(); std::thread::spawn(move || f(&post)); }
}
impl Outside for Real {
    fn connect(&self, id: u32) {
        self.work(move |post| {
            let p = post.clone();
            let on = move |m: Option<FromEngine>| p.send(match m { Some(m) => News::Says(id, m), None => News::Gone(id) });
            post.send(match Client::connect(on) { Ok(c) => News::Connected(id, Box::new(c)), Err(_) => News::NoEngine(id) });
        });
    }
    fn install(&self) { self.work(|post| post.send(News::Installed(crate::install::ask_to_install()))) }
    fn replace(&self, other: Option<Box<dyn Engine>>) {
        self.work(|post| post.send(News::Replaced(if installed_copy_runs() { drop(other); crate::install::ask_to_install() } else { quit(other) && start() })))
    }
    fn start(&self) { self.work(|post| if program(own_exe(), Path::exists).is_some() { start(); } else { post.send(News::Uninstalled) }) }
    fn open(&self, folder: Folder) {
        self.work(move |post| {
            let dir = match folder { Folder::Pictures => known_folder(&FOLDERID_Screenshots), Folder::Logs => known_folder(&FOLDERID_LocalAppData).map(|d| d.join("MacButWindows").join("logs")) };
            if !dir.is_some_and(|d| super::open_folder(&d)) { post.send(News::Missing(folder)) }
        });
    }
    fn clock(&self) -> Clock { Clock::now() }
}
/// Without arguments our program becomes the guard, which starts the rest.
fn start() -> bool { program(own_exe(), Path::exists).is_some_and(|exe| Command::new(exe).spawn().is_ok()) }
/// Updating and uninstalling rename the file of this window while it is open. Then the program is the one that has the real name now, if there is one.
fn program(own: PathBuf, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if own.extension().is_none_or(|e| e != "old") { return Some(own) }
    Some(own.with_file_name("MacButWindows.exe")).filter(|p| exists(p))
}
fn quit(other: Option<Box<dyn Engine>>) -> bool {
    if !other.is_some_and(|e| e.send(ToEngine::Quit)) && guard_runs() { return false }
    let end = Instant::now() + Duration::from_secs(10);
    while guard_runs() {
        if Instant::now() >= end { return false }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}
/// The copy in `Program Files` is the one that runs. Windows names the path of a program even if it runs as administrator.
fn installed_copy_runs() -> bool {
    let Some(exe) = task::install_folder().map(|d| d.join("MacButWindows.exe")) else { return false };
    let me = std::process::id();
    super::processes().into_iter().any(|(pid, _)| pid != me && super::exe_of(pid).is_some_and(|e| super::same_path(&e, &exe)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy { No, /** Start was pressed. */ Starting, /** Windows asks for permission. */ Installing, Replacing, /** The new copy has been started. */ Restarting }

struct App {
    me: Weak<RefCell<App>>, ui: slint::Weak<SettingsWindow>, outside: Box<dyn Outside>, news: Receiver<News>,
    engine: Option<Box<dyn Engine>>, /** Counts the connections, so that late news from an old one is recognised. */ connection: u32, tries: u32,
    stage: Stage, busy: Busy,
    /// What the engine said last, with the changes made here since.
    state: Option<State>,
    other_version: u32,
    /// Counts the recordings; the last one is still running.
    recording: Option<u32>, recordings: u32,
    hint: &'static str, trouble: String, welcome: bool,
    /// Renews the battery text. It ends with the window.
    age: Timer,
}

impl App {
    fn open(ui: &SettingsWindow, news: Receiver<News>, outside: Box<dyn Outside>) -> Rc<RefCell<App>> {
        let app = Rc::new_cyclic(|me| RefCell::new(App {
            me: me.clone(), ui: ui.as_weak(), outside, news, engine: None, connection: 0, tries: TRIES, stage: Stage::Waiting, busy: Busy::No,
            state: None, other_version: 0, recording: None, recordings: 0, hint: "", trouble: String::new(), welcome: false, age: Timer::default(),
        }));
        let on = |f: fn(&mut App)| { let me = Rc::downgrade(&app); move || act(&me, f) };
        ui.on_news(on(App::read_news));
        ui.on_record(on(App::record)); ui.on_cancel_record(on(App::cancel_record));
        ui.on_page_left(on(|a| if a.recording.is_some() { a.cancel_record() }));
        ui.on_start_app(on(App::start)); ui.on_replace(on(App::replace));
        ui.on_welcome_done(on(|a| a.welcome = false)); ui.on_trouble_seen(on(|a| a.trouble.clear()));
        ui.on_open_pictures(on(|a| a.outside.open(Folder::Pictures))); ui.on_open_logs(on(|a| a.outside.open(Folder::Logs)));
        let me = Rc::downgrade(&app); ui.on_set(move |which, to| act(&me, |a| a.set(which, to)));
        let me = Rc::downgrade(&app); ui.on_set_driver(move |i| act(&me, |a| a.change(|c| if let Some(d) = driver::CHOICES.get(i as usize) { c.driver_integration = d.0 })));
        ui.set_driver_title(driver::TITLE.into()); ui.set_driver_choices(ModelRc::new(VecModel::from_iter(driver::CHOICES.iter().map(|d| SharedString::from(d.1)))));
        let me = Rc::downgrade(&app); ui.on_set_option_keys(move |i| act(&me, |a| a.change(|c| c.option_chars = OPTION_CHARS[(i as usize).min(2)])));
        let w = ui.as_weak(); ui.on_leave(move || if let Some(ui) = w.upgrade() { let _ = ui.hide(); });
        let w = ui.as_weak(); ui.on_title_color_changed(move || if let Some(ui) = w.upgrade() { super::color_title(ui.window(), ui.get_title_color()) });
        let me = Rc::downgrade(&app); app.borrow().age.start(TimerMode::Repeated, AGE, move || if let Some(a) = me.upgrade() { a.borrow().show_battery() });
        fill(ui);
        app.borrow_mut().connect();
        app.borrow().show();
        app
    }
    fn after(&self, time: Duration, f: impl FnOnce(&mut App) + 'static) { let me = self.me.clone(); Timer::single_shot(time, move || act(&me, f)); }

    // ---- The connection ----

    fn connect(&mut self) { self.connection += 1; self.outside.connect(self.connection) }
    fn say(&self, m: ToEngine) { if let Some(e) = &self.engine { e.send(m); } } // if it is gone, `News::Gone` follows
    fn read_news(&mut self) { while let Ok(n) = self.news.try_recv() { self.hear(n) } }
    fn hear(&mut self, n: News) {
        match n {
            News::Connected(id, e) if id == self.connection => {
                self.engine = Some(e);
                self.say(ToEngine::Hello { build: BUILD, role: Role::Settings });
                self.say(ToEngine::GetState);
            }
            News::Says(id, m) if id == self.connection => self.answer(m),
            News::NoEngine(id) if id == self.connection => self.no_engine(),
            News::Gone(id) if id == self.connection && self.busy != Busy::Replacing => {
                self.engine = None;
                self.recording = None;
                self.tries = TRIES;
                self.no_engine();
            }
            News::Installed(true) | News::Replaced(true) => {
                self.busy = Busy::Restarting;
                self.tries = TRIES;
                if self.engine.is_none() { self.stage = Stage::Waiting; self.connect() } else { self.say(ToEngine::GetState) } // the new copy was quicker than this news
                self.after(RETRY * TRIES, |a| if a.busy == Busy::Restarting { a.busy = Busy::No });
            }
            // The installer has ended the running copy first. Without it the user would sit there with a plain Windows keyboard.
            News::Installed(false) if self.engine.is_none() => { self.start(); self.trouble = "The installation did not work. MacButWindows was started again as before, without start at login.".into() }
            News::Installed(false) => { self.busy = Busy::No; self.trouble = "Nothing was changed: Windows did not get your permission, or the installation failed.".into() }
            News::Replaced(false) => {
                self.busy = Busy::No;
                self.trouble = format!("Version {} is still running. Choose Replace again, and say yes when Windows asks for permission. If that does not help, restart the PC first.", version(self.other_version));
                self.tries = TRIES;
                self.connect();
            }
            News::Uninstalled => { (self.stage, self.busy, self.tries) = (Stage::Gone, Busy::No, 0); self.trouble = "MacButWindows was uninstalled.".into() }
            News::Missing(Folder::Pictures) => self.trouble = "There is no Screenshots folder yet. Windows makes it when Snipping Tool saves its first picture.".into(),
            News::Missing(Folder::Logs) => self.trouble = "There is no log folder yet.".into(),
            _ => {}
        }
    }
    fn no_engine(&mut self) {
        let waits = matches!(self.busy, Busy::Installing | Busy::Restarting);
        if waits { self.stage = Stage::Waiting } else if self.state.is_none() || self.tries <= TRIES - QUIET { self.stage = Stage::Gone }
        if self.tries == 0 {
            if self.busy == Busy::Starting { self.trouble = "MacButWindows did not start. Restart the PC and try again.".into() }
            (self.stage, self.busy) = (Stage::Gone, Busy::No);
            return;
        }
        if self.busy != Busy::Installing { self.tries -= 1 } // the user may take a while to answer Windows
        let id = self.connection;
        self.after(RETRY, move |a| if a.connection == id && a.engine.is_none() { a.connect() });
    }
    fn answer(&mut self, m: FromEngine) {
        match m {
            FromEngine::State(s) => {
                if self.busy != Busy::Installing { self.busy = Busy::No }
                self.stage = Stage::Ready;
                self.state = Some(s);
                if !s.enabled { self.recording = None }
                if !s.config.welcomed && !self.welcome {
                    self.welcome = true;
                    self.change(|c| c.welcomed = true);
                }
            }
            // This window was open during an update: it must not offer the way back.
            FromEngine::WrongBuild { running } => { self.stage = if running > BUILD { Stage::Outdated } else { Stage::OtherVersion }; self.busy = Busy::No; self.other_version = running }
            FromEngine::Recorded(chord) => if self.recording.take().is_some() && let (Some(c), Some(s)) = (chord, self.state) {
                self.hint = "";
                if (Config { toggle: c, ..s.config }).check().is_ok() { self.change(|x| x.toggle = c) } else { self.hint = REFUSED }
            },
            FromEngine::Rejected(ConfigError::UnsafeToggle) if self.recording.is_some() => self.hint = REFUSED, // it goes on listening
            FromEngine::Rejected(_) => { self.trouble = "MacButWindows did not accept this change.".into(); self.say(ToEngine::GetState) }
            _ => {}
        }
    }

    // ---- What the user does ----

    /// The window shows it at once. Should the engine see it differently, its answer puts it right.
    fn change(&mut self, f: impl FnOnce(&mut Config)) {
        let Some(s) = &mut self.state else { return };
        f(&mut s.config);
        let c = s.config;
        self.say(ToEngine::SetConfig(c));
    }
    fn set(&mut self, which: Setting, on: bool) {
        match which {
            Setting::On => {
                if let Some(s) = &mut self.state { s.enabled = on }
                if !on { self.recording = None }
                self.say(ToEngine::SetEnabled(on));
            }
            Setting::Login if on => { self.busy = Busy::Installing; self.trouble.clear(); self.outside.install() }
            Setting::Login => {
                if let Some(s) = &mut self.state { s.notes.start_at_login = false }
                self.say(ToEngine::DisableStartAtLogin);
                self.after(Duration::from_secs(5), |a| {
                    let Some(s) = a.state.filter(|s| a.busy == Busy::No && s.notes.start_at_login) else { return };
                    a.trouble = if s.elevated { "Start at login could not be turned off. Restart the PC and try again." }
                        else { "Start at login could not be turned off, because MacButWindows runs without administrator rights. Restart the PC and try again, or uninstall it in Windows Settings > Apps." }.into();
                });
            }
            Setting::FunctionKeys => self.change(|c| c.top_row = if on { TopRow::Function } else { TopRow::Media }),
            Setting::TextNavigation => self.change(|c| c.text_navigation = on),
            Setting::CommandMouse => self.change(|c| c.command_mouse = on),
            Setting::FinderKeys => self.change(|c| c.finder_keys = on),
            Setting::QuickLook => self.change(|c| c.quick_look = on),
            Setting::Screenshots => self.change(|c| c.screenshots = on),
            Setting::InsertIsEject => self.change(|c| c.insert_is_eject = on),
        }
    }
    fn record(&mut self) {
        self.hint = "";
        self.recordings += 1;
        let this = self.recordings;
        self.recording = Some(this);
        self.say(ToEngine::RecordChord);
        self.after(RECORDING, move |a| if a.recording == Some(this) { a.recording = None });
    }
    fn cancel_record(&mut self) { self.recording = None; self.hint = ""; self.say(ToEngine::CancelRecord) }
    fn start(&mut self) {
        self.busy = Busy::Starting;
        self.trouble.clear();
        let idle = self.tries == 0;
        self.tries = TRIES;
        self.outside.start();
        if idle { self.connect() } // otherwise the next try is on its way already
    }
    fn replace(&mut self) { self.busy = Busy::Replacing; self.trouble.clear(); self.outside.replace(self.engine.take()) }

    // ---- What the user sees ----

    /// Hidden without an Apple keyboard.
    fn show_battery(&self) {
        let (Some(ui), Some(s)) = (self.ui.upgrade(), self.state) else { return };
        ui.set_battery(if s.notes.apple_keyboard { battery::settings_row(s.battery, &self.outside.clock()) } else { String::new() }.into());
    }
    fn show(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.set_stage(self.stage);
        ui.set_busy(matches!(self.busy, Busy::Starting | Busy::Replacing));
        ui.set_waiting_for(if self.busy == Busy::No { "Connecting…" } else { "Starting MacButWindows again…" }.into());
        ui.set_running_version(version(self.other_version).into());
        ui.set_trouble(self.trouble.as_str().into());
        ui.set_welcome(self.welcome);
        ui.set_recording(self.recording.is_some());
        ui.set_record_hint(self.hint.into());
        self.show_battery();
        let Some(State { enabled, elevated, config: c, notes, .. }) = self.state else { return };
        let installing = matches!(self.busy, Busy::Installing | Busy::Restarting);
        ui.set_on(enabled);
        ui.set_login(notes.start_at_login || installing);
        ui.set_login_busy(installing);
        ui.set_login_about(match (installing, notes.start_at_login, elevated) {
            (true, ..) => "Windows asks for your permission.",
            (_, true, true) => "Shortcuts also work in apps that run as administrator.",
            (_, true, false) => "From the next sign-in, shortcuts also work in apps that run as administrator.",
            (_, false, true) => "Windows asks for your permission once.",
            (_, false, false) => "Shortcuts do not work in apps that run as administrator. Windows asks for your permission once.",
        }.into());
        // The same decision as in the engine, made from the same two things: what was found and what is chosen.
        let with = Integration::new(&c, notes.apple_keyboard, notes.driver);
        ui.set_driver_choice(driver::CHOICES.iter().position(|d| d.0 == c.driver_integration).unwrap_or(0) as i32);
        ui.set_driver_about(if with.missing { "" } else { with.in_words() }.into()); // then it stands above, where nobody can miss it
        ui.set_function_keys(c.top_row == TopRow::Function);
        ui.set_function_keys_idle(with.why_idle().unwrap_or("").into());
        ui.set_option_keys(OPTION_CHARS.iter().position(|o| *o == c.option_chars).unwrap_or(0) as i32);
        ui.set_text_navigation(c.text_navigation);
        ui.set_command_mouse(c.command_mouse);
        ui.set_finder_keys(c.finder_keys);
        ui.set_quick_look(c.quick_look);
        ui.set_screenshots(c.screenshots);
        ui.set_insert_is_eject(c.insert_is_eject);
        ui.set_insert_is_eject_idle(with.why_no_eject().unwrap_or("").into());
        ui.set_magic_utilities(notes.apple_keyboard && notes.driver == Driver::MagicUtilities);
        ui.set_toggle(shortcut(c.toggle));
        let list = |all: &[(bool, &str)]| ModelRc::new(VecModel::from_iter(all.iter().filter(|n| n.0).map(|n| SharedString::from(n.1))));
        let general = [
            (notes.config_was_damaged, "The settings file could not be read, so all settings are back to their defaults. The old file is still there under the name config.bad.toml."),
            (notes.not_saved, "Your changes will be lost when the app restarts."),
            (notes.toggle_hotkey_taken, "Another program uses the on/off shortcut too. If both react, record a different one."),
        ];
        let keyboard = [
            (!notes.apple_keyboard, "No Apple keyboard is connected, so the top row works as F1 to F12."),
            (with.missing, driver::MISSING),
        ];
        let explorer = [(notes.peek_running && c.quick_look, "PowerToys Peek is running and also opens a preview with Space. Turn off one of the two.")];
        ui.set_general_notes(list(&general));
        ui.set_keyboard_notes(list(&keyboard));
        ui.set_explorer_notes(list(&explorer));
    }
}
/// Every event ends here: something changes, then the window shows it.
fn act(me: &Weak<RefCell<App>>, f: impl FnOnce(&mut App)) {
    let Some(app) = me.upgrade() else { return };
    f(&mut app.borrow_mut());
    app.borrow().show();
}

/// In the order of the buttons.
const OPTION_CHARS: [OptionChars; 3] = [OptionChars::Both, OptionChars::Left, OptionChars::Off];

/// What never changes while the window is open.
fn fill(ui: &SettingsWindow) {
    let row = |(chord, what): &(&str, &str)| HelpRow { what: (*what).into(), keys: chord.parse().map(shortcut).unwrap_or_default() };
    ui.set_version(version(BUILD).into());
    ui.set_help(ModelRc::new(VecModel::from_iter(rules::HELP.iter().map(|(title, rows)| HelpGroup { title: (*title).into(), rows: ModelRc::new(VecModel::from_iter(rows.iter().map(row))) }))));
    ui.set_pictures(ModelRc::new(VecModel::from_iter(rules::HELP.iter().flat_map(|g| g.1).filter(|r| r.1.contains("picture") || r.1.contains("Snipping")).map(row))));
    ui.set_limits(ModelRc::new(VecModel::from_iter(rules::LIMITS.iter().map(|l| { let (text, lines) = split_limit(l); Limit { text: text.into(), lines: lines.into() } }))));
    let licences = concat!(include_str!("../../../../LICENSE"), "\n\n", include_str!("../../../../THIRD-PARTY.md"));
    ui.set_licences(ModelRc::new(VecModel::from_iter(licences.lines().filter_map(licence_line).map(SharedString::from))));
}

/// 10203 is version 1.2.3.
fn version(build: u32) -> String { format!("{}.{}.{}", build / 10000, build / 100 % 100, build % 100) }

/// Some limits end with lines for the file of another program. They get a Copy button.
fn split_limit(limit: &str) -> (&str, String) {
    for file in ["keybindings.json: ", ".inputrc: "] {
        if let Some(at) = limit.find(file) { let (text, lines) = limit.split_at(at + file.len()); return (text.trim_end(), lines.replace("}, {", "},\n{")) }
    }
    (limit, String::new())
}

/// The file is a page for GitHub. Without its table signs the list of crates is easier to read.
fn licence_line(line: &str) -> Option<String> {
    if ["|---", "| Crate", "```", "This file is written by"].iter().any(|s| line.starts_with(s)) { return None }
    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
    let [_, link, version, _, licence, _] = cells[..] else { return Some(line.trim_start_matches("# ").trim_start_matches("## ").into()) };
    let (name, url) = link.trim_matches(['[', ')']).split_once("](").unwrap_or((link, ""));
    Some(format!("{name} {version}: {licence}, {url}"))
}

/// As in a Mac menu: Control, Option, Shift, Command, then the key.
fn shortcut(c: Chord) -> Shortcut {
    let text = Chord { mods: Mods::NONE, key: c.key }.to_string();
    let (sign, word) = match text.as_str() {
        "left" => ("←", "Left arrow"), "right" => ("→", "Right arrow"), "up" => ("↑", "Up arrow"), "down" => ("↓", "Down arrow"),
        "backspace" => ("⌫", "Backspace"), "delete" => ("⌦", "Delete"), "return" => ("↩", "Return"), "tab" => ("⇥", "Tab"),
        "comma" => (",", "Comma"), "`" => ("`", "Backtick"), t => (t, t),
    };
    let word = { let mut w = word.replace('_', " "); if let Some(first) = w.get_mut(..1) { first.make_ascii_uppercase() } w };
    let (mut signs, mut words) = (String::new(), String::new());
    for (m, s, w) in [(Mods::CTRL, "⌃", "Control "), (Mods::OPT, "⌥", "Option "), (Mods::SHIFT, "⇧", "Shift "), (Mods::CMD, "⌘", "Command ")] { if c.mods.has(m) { signs += s; words += w } }
    let key = if sign.is_ascii() && sign.len() > 1 { word.clone() } else { sign.to_uppercase() };
    Shortcut { signs: signs.into(), key: key.into(), words: (words + &word).into() }
}

#[cfg(all(test, debug_assertions))] // see `screen`
mod tests {
    use super::super::screen::{Screen, picture_folder};
    use super::*;
    use i_slint_backend_testing::AccessibleRole as Is;
    use mbw_core::config::DriverIntegration;
    use mbw_core::proto::Notes;
    use slint::language::ColorScheme;
    use slint::platform::Key;
    use mbw_core::names::LocalTime;
    use slint::{LogicalPosition, Model};
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Did { Connect(u32), Install, Replace(bool), Start, Open(Folder) }
    struct Pretend(Rc<RefCell<Vec<Did>>>, Rc<Cell<u64>>);
    impl Outside for Pretend {
        fn connect(&self, id: u32) { self.0.borrow_mut().push(Did::Connect(id)) }
        fn install(&self) { self.0.borrow_mut().push(Did::Install) }
        fn replace(&self, other: Option<Box<dyn Engine>>) { self.0.borrow_mut().push(Did::Replace(other.is_some())) }
        fn start(&self) { self.0.borrow_mut().push(Did::Start) }
        fn open(&self, folder: Folder) { self.0.borrow_mut().push(Did::Open(folder)) }
        /// The first day, midnight at 0.
        fn clock(&self) -> Clock { Clock { now: self.1.get(), h24: false, local: |at| LocalTime { year: 1970, month: 1, day: (at / 86400) as u8 + 1, hour: (at / 3600 % 24) as u8, minute: (at / 60 % 60) as u8, second: 0 } } }
    }
    type Sent = Arc<Mutex<Vec<ToEngine>>>;
    struct Line(Sent);
    impl Engine for Line { fn send(&self, m: ToEngine) -> bool { self.0.lock().unwrap().push(m); true } }

    struct Bench { s: Screen<SettingsWindow>, app: Rc<RefCell<App>>, tx: Sender<News>, did: Rc<RefCell<Vec<Did>>>, sent: Sent, /** Seconds. */ clock: Rc<Cell<u64>> }
    const AFTERNOON: u64 = 15 * 3600 + 52 * 60;
    const PLAIN: Notes = Notes { apple_keyboard: true, driver: Driver::None, start_at_login: false, toggle_hotkey_taken: false, config_was_damaged: false, not_saved: false, peek_running: false };
    fn seen() -> Config { Config { welcomed: true, ..Config::default() } }
    fn state(config: Config, notes: Notes) -> State { State { enabled: true, elevated: false, config, notes, battery: None } }
    impl Bench {
        fn new() -> Bench { Bench::sized(1.) }
        fn sized(scale: f32) -> Bench { Bench::with(SIZE, scale) }
        fn with(size: (f32, f32), scale: f32) -> Bench {
            let s = Screen::new(SettingsWindow::new, size, scale);
            let (tx, news) = channel();
            let (did, clock) = (Rc::default(), Rc::new(Cell::new(AFTERNOON)));
            let app = App::open(&s.ui, news, Box::new(Pretend(Rc::clone(&did), Rc::clone(&clock))));
            Bench { s, app, tx, did, sent: Sent::default(), clock }
        }
        /// Connected, with the default settings.
        fn ready() -> Bench { Bench::ready_in(SIZE) }
        fn ready_in(size: (f32, f32)) -> Bench { let b = Bench::with(size, 1.); b.connected(); b.says(state(seen(), PLAIN)); b.take(); b.did(); b }
        fn hear(&self, n: News) { assert!(self.tx.send(n).is_ok()); self.s.ui.invoke_news(); self.s.wait(0) }
        fn id(&self) -> u32 { self.app.borrow().connection }
        fn connected(&self) { self.hear(News::Connected(self.id(), Box::new(Line(self.sent.clone())))) }
        fn says(&self, s: State) { self.hear(News::Says(self.id(), FromEngine::State(s))) }
        fn answers(&self, m: FromEngine) { self.hear(News::Says(self.id(), m)) }
        fn gone(&self) { self.hear(News::Gone(self.id())) }
        /// What was sent since the last call.
        fn take(&self) -> Vec<ToEngine> { std::mem::take(&mut *self.sent.lock().unwrap()) }
        fn did(&self) -> Vec<Did> { std::mem::take(&mut *self.did.borrow_mut()) }
        /// Time passes, and every try to connect fails.
        fn alone(&self, ms: u64) -> usize {
            let mut tries = 0;
            for _ in 0..ms / 100 { self.s.wait(100); for d in self.did() { if let Did::Connect(id) = d { tries += 1; self.hear(News::NoEngine(id)) } } }
            tries
        }
        fn page(&self, name: &str) { self.s.click(Is::ListItem, name) }
        fn driver(&self) -> String { self.s.find(Is::Combobox, driver::TITLE).unwrap().accessible_value().unwrap().to_string() }
        /// Where a row of the open list is. Slint counts from the corner of the list, which hangs 4 below the button.
        fn row(&self, name: &str) -> LogicalPosition { let (button, row) = (self.s.find(Is::Combobox, driver::TITLE).unwrap(), self.s.middle(Is::ListItem, name)); let at = button.absolute_position(); LogicalPosition::new(at.x + row.x, at.y + button.size().height + 4. + row.y) }
        fn list_is_open(&self) -> bool { let open = self.s.find(Is::Combobox, driver::TITLE).unwrap().accessible_expanded().unwrap(); assert_eq!(open, self.s.find(Is::ListItem, "Automatic").is_some()); open }
        fn is_on(&self, name: &str) -> bool { self.s.find(Is::Switch, name).unwrap().accessible_checked().unwrap() }
        fn chosen(&self) -> Vec<String> { self.s.all(Is::RadioButton).iter().filter(|r| r.accessible_checked() == Some(true)).map(|r| r.accessible_label().unwrap().to_string()).collect() }
    }

    #[test] fn every_switch_sends_the_whole_config() {
        let notes = Notes { driver: Driver::MagicUtilities, ..PLAIN }; // with it the switch for F1 is greyed, without it the one for Insert
        let b = Bench::ready();
        let mut c = seen();
        for (page, name, change) in [
            ("Keyboard", "Use F1, F2, etc. as standard function keys", (|c, on| c.top_row = if on { TopRow::Function } else { TopRow::Media }) as fn(&mut Config, bool)),
            ("Keyboard", "Mac keys for moving in text", |c, on| c.text_navigation = on),
            ("Keyboard", "cmd+click and cmd+scroll", |c, on| c.command_mouse = on),
            ("Explorer", "Finder keys", |c, on| c.finder_keys = on),
            ("Explorer", "Quick Look", |c, on| c.quick_look = on),
            ("Screenshots", "Mac shortcuts for screenshots", |c, on| c.screenshots = on),
            ("Keyboard", EJECT, |c, on| c.insert_is_eject = on),
        ] {
            let notes = if name == EJECT { notes } else { PLAIN }; b.says(state(c, notes));
            b.page(page);
            let was = b.is_on(name);
            for on in [!was, was, !was] { // the last change stays, so that the next switch must send it too
                b.s.click(Is::Switch, name);
                change(&mut c, on);
                assert_eq!(b.take(), [ToEngine::SetConfig(c)], "{name}"); assert_eq!(b.is_on(name), on);
                b.says(state(c, notes)); assert_eq!(b.is_on(name), on);
            }
        }
        assert_eq!(c, Config { top_row: TopRow::Function, text_navigation: false, command_mouse: false, finder_keys: false, quick_look: false, screenshots: false, insert_is_eject: false, ..seen() });
    }
    const EJECT: &str = "Insert acts as Eject";
    /// It works exactly while Eject can arrive, and says why not in every other case. What to choose in Magic Utilities stands there whenever that is
    /// installed: Clear works with the dropdown on Off as well, and only then a wrong choice there would be a riddle.
    #[test] fn eject_in_the_settings() {
        let b = Bench::ready_in((780., 800.)); b.page("Keyboard"); let ignored = Config { driver_integration: DriverIntegration::Off, ..seen() }; let mu = Notes { driver: Driver::MagicUtilities, ..PLAIN };
        for (config, notes, works, why, hint) in [
            (seen(), PLAIN, false, "gets no signal from the Eject key", false), (seen(), mu, true, "The Insert key of every other keyboard does the same", true), (ignored, mu, false, "ignored above", true),
            (seen(), Notes { apple_keyboard: false, ..mu }, false, "as soon as an Apple keyboard is connected", false), (seen(), Notes { driver: Driver::Other, ..PLAIN }, false, "gets no signal from the Eject key", false),
        ] {
            b.says(state(config, notes)); assert_eq!(b.s.find(Is::Switch, EJECT).unwrap().accessible_enabled(), Some(works), "{notes:?}"); assert!(b.s.says(why), "{why}"); assert_eq!((b.s.says("puts the PC to sleep"), b.s.says("Set Eject to Insert and Clear to NumLock"), b.s.says("Off hides a key from every program")), (works, hint, hint), "{notes:?}");
            assert!(b.is_on(EJECT)); b.s.click(Is::Switch, EJECT); assert_eq!(b.take(), if works { vec![ToEngine::SetConfig(Config { insert_is_eject: false, ..config })] } else { vec![] });
        }
        assert!(b.s.says("the fn and Eject keys cannot be used") && b.s.says("the Num Lock key is Clear"));
    }
    #[test] fn option_characters() {
        let b = Bench::ready(); b.page("Keyboard"); assert_eq!(b.chosen(), ["Both keys"]);
        for (name, to) in [("Off", OptionChars::Off), ("Left only", OptionChars::Left), ("Both keys", OptionChars::Both)] {
            b.s.click(Is::RadioButton, name); assert_eq!(b.take(), [ToEngine::SetConfig(Config { option_chars: to, ..seen() })]); assert_eq!(b.chosen(), [name]);
            b.s.click(Is::RadioButton, name); assert_eq!(b.take(), []); // chosen already
        }
        b.says(state(Config { option_chars: OptionChars::Left, ..seen() }, PLAIN)); assert_eq!(b.chosen(), ["Left only"]);
    }
    #[test] fn the_battery_of_the_keyboard() {
        use mbw_core::proto::{Battery, BatterySource}; let b = Bench::ready(); b.page("Keyboard"); assert!(b.s.says("Keyboard battery") && b.s.says("Not known at the moment"));
        let with = |source| State { battery: Some(Battery { percent: 86, charging: Some(true), source, at: AFTERNOON }), ..state(seen(), PLAIN) };
        b.says(with(BatterySource::Keyboard)); assert!(b.s.says("86%, charging")); b.says(with(BatterySource::MagicUtilities)); assert!(b.s.says("reported by Magic Utilities") && !b.s.says("charging"));
        // Nobody touches anything and the engine has nothing to say. A minute later the text is right all the same, until it disappears.
        let later = |hours: u64, text: &str| { b.clock.set(AFTERNOON + hours * 3600); assert!(!b.s.says(text), "{text}"); b.s.wait(AGE.as_millis() as u64); assert!(b.s.says(text), "{text}") };
        assert!(b.s.says("86% at 3:52 PM")); later(9, "86% yesterday at 3:52 PM"); later(24, "Not known at the moment"); b.clock.set(AFTERNOON); b.says(with(BatterySource::Keyboard)); assert!(b.s.says("86%, charging")); later(1, "86% at 3:52 PM"); assert_eq!((b.take(), b.did()), (vec![], vec![]));
        b.says(state(seen(), Notes { apple_keyboard: false, ..PLAIN })); assert!(!b.s.says("Keyboard battery")); b.s.wait(60_000); assert!(!b.s.says("Keyboard battery"));
    }
    #[test] fn the_dropdown_for_magic_utilities() {
        let b = Bench::ready(); b.page("Keyboard"); assert_eq!(b.driver(), "Automatic"); assert!(b.s.says("MacButWindows handles the top row itself"));
        let pick = |name: &str| { b.s.click(Is::Combobox, driver::TITLE); b.s.click_at(b.row(name)) }; let with = |driver_integration| Config { driver_integration, ..seen() };
        for (name, to) in [("Off", DriverIntegration::Off), ("Magic Utilities", DriverIntegration::MagicUtilities), ("Automatic", DriverIntegration::Auto)] {
            pick(name); assert_eq!(b.take(), [ToEngine::SetConfig(with(to))]); assert_eq!(b.driver(), name); assert!(!b.list_is_open()); b.says(state(with(to), PLAIN)); assert_eq!(b.driver(), name);
        }
        const SWITCH: &str = "Use F1, F2, etc. as standard function keys"; let works = || b.s.find(Is::Switch, SWITCH).unwrap().accessible_enabled().unwrap();
        // The driver goes while the window is open, and with it everything that depends on it.
        let mu = Notes { driver: Driver::MagicUtilities, ..PLAIN };
        b.says(state(seen(), mu)); assert!(b.s.says("Magic Utilities was found") && b.s.says("use the fn lock in Magic Utilities") && !works()); b.s.click(Is::Switch, SWITCH); assert_eq!(b.take(), []);
        b.says(state(seen(), PLAIN)); assert!(b.s.says("MacButWindows handles the top row itself") && works() && !b.s.says("Magic Utilities was"));
        b.says(state(with(DriverIntegration::MagicUtilities), mu)); assert!(!b.s.says("not found")); b.says(state(with(DriverIntegration::MagicUtilities), PLAIN)); assert!(b.s.says("not found") && b.s.says("Choose Automatic") && !works());
        b.says(state(with(DriverIntegration::Off), mu)); assert!(b.s.says("installed but ignored") && works() && !b.s.says("not found")); assert_eq!(b.driver(), "Off");
        // Refused by the engine, and changed by somebody else.
        pick("Automatic"); assert_eq!(b.driver(), "Automatic"); b.take(); b.answers(FromEngine::Rejected(ConfigError::TooBig)); b.says(state(with(DriverIntegration::Off), mu)); assert_eq!(b.driver(), "Off");
    }
    /// Every choice acts at once, so one that is only passed over must never be sent: it would take the top row away for a moment.
    #[test] fn only_a_click_or_return_chooses_in_the_dropdown() {
        let b = Bench::ready_in((780., 800.)); b.page("Keyboard"); let off = [ToEngine::SetConfig(Config { driver_integration: DriverIntegration::Off, ..seen() })]; let open = || b.s.click(Is::Combobox, driver::TITLE);
        // With the arrow keys past Magic Utilities, and too far at both ends.
        open(); assert!(b.list_is_open()); for _ in 0..4 { b.s.press(Key::DownArrow); assert_eq!((b.take().len(), b.driver().as_str()), (0, "Automatic")); } b.s.press(Key::Return); assert_eq!(b.take(), off); assert!(!b.list_is_open()); assert_eq!(b.driver(), "Off");
        // The pointer still rests on it, and it has the focus. The wheel belongs to the page, which has no reason to scroll at this height; the small one below has.
        for by in [-120., 120., -1., 1., 30.] { b.s.wheel(b.s.middle(Is::Combobox, driver::TITLE), by); } assert_eq!((b.take().len(), b.driver().as_str()), (0, "Off"));
        let small = Bench::with((640., 420.), 1.); small.connected(); small.says(state(seen(), PLAIN)); small.page("Keyboard"); small.take(); let top = || small.s.middle(Is::Combobox, driver::TITLE); let before = top();
        small.s.click_at(before); small.s.press(Key::Escape); small.s.wheel(before, -30.); assert!(top().y < before.y, "it scrolls"); assert_eq!(small.take(), []);
        // Esc and a click elsewhere leave everything as it is. So do the pointer and the wheel over the open list, and the choice that is chosen already.
        for leave in 0..4 {
            open(); b.s.press(Key::UpArrow); b.s.point(b.row("Magic Utilities")); for by in [120., -120.] { b.s.wheel(b.row("Automatic"), by); b.s.wheel(b.row("Off"), by); }
            assert!(b.list_is_open(), "{leave}");
            match leave { 0 => b.s.press(Key::Escape), 1 => b.s.click_at(b.row("Off")), 2 => { b.s.point(b.row("Off")); b.s.press(Key::Return) } _ => b.s.click(Is::Groupbox, "Option types special characters") }
            assert_eq!((b.take().len(), b.driver().as_str(), b.list_is_open()), (0, "Off", false), "{leave}");
        }
    }
    #[test] fn the_dropdown_with_the_keyboard() {
        let b = Bench::ready(); b.page("Keyboard"); b.s.press(Key::Tab); b.s.press(Key::Tab); // the first stop is the page itself, to scroll it
        for (open, choose) in [(Key::Space, Key::Return), (Key::Return, Key::Space), (Key::DownArrow, Key::Return), (Key::UpArrow, Key::Return)] {
            b.s.press(open); assert!(b.list_is_open()); assert_eq!(b.take(), []); b.s.press(Key::End); b.s.press(Key::UpArrow); b.s.press(choose); assert_eq!(b.take(), [ToEngine::SetConfig(Config { driver_integration: DriverIntegration::MagicUtilities, ..seen() })]);
            b.s.press(open); b.s.press(Key::Home); b.s.press(choose); assert_eq!(b.take(), [ToEngine::SetConfig(seen())], "the focus is back on the button"); assert!(!b.list_is_open());
        }
        b.s.press(Key::Space); b.s.press(Key::DownArrow); b.s.press(Key::Escape); assert!(!b.list_is_open()); assert_eq!(b.take(), []); b.s.press(Key::Tab); b.s.press(Key::Space); assert_eq!(b.take(), [ToEngine::SetConfig(Config { top_row: TopRow::Function, ..seen() })], "Tab goes on from there");
        // Held down, the key that opens the list does not choose as well.
        let b = Bench::ready(); b.page("Keyboard"); b.s.press(Key::Tab); b.s.press(Key::Tab); b.s.hold(Key::Return); assert!(b.list_is_open()); assert_eq!(b.take(), []);
    }
    #[test] fn on_and_off() {
        let b = Bench::ready(); b.s.click(Is::Switch, "MacButWindows"); assert_eq!(b.take(), [ToEngine::SetEnabled(false)]); assert!(b.s.says("Off until you turn it on or sign in again. Every key does what it does in Windows."));
        b.says(State { enabled: false, ..state(seen(), PLAIN) });
        b.s.click(Is::Button, "Record another on/off shortcut"); assert_eq!(b.take(), [], "there is no hook to record with"); assert!(b.s.says("turn it on first"));
        b.s.click(Is::Switch, "MacButWindows"); assert_eq!(b.take(), [ToEngine::SetEnabled(true)]);
    }
    #[test] fn a_change_that_is_refused_is_undone() {
        let b = Bench::ready(); b.page("Explorer"); b.s.click(Is::Switch, "Quick Look"); b.take(); assert!(!b.is_on("Quick Look"));
        b.answers(FromEngine::Rejected(ConfigError::TooBig)); assert_eq!(b.take(), [ToEngine::GetState]); b.says(state(seen(), PLAIN));
        assert!(b.is_on("Quick Look")); assert!(b.s.says("did not accept")); b.s.click(Is::Button, "OK"); assert!(!b.s.says("did not accept"));
    }

    #[test] fn the_first_run_page_comes_once() {
        let b = Bench::new(); b.connected(); assert_eq!(b.take(), [ToEngine::Hello { build: BUILD, role: Role::Settings }, ToEngine::GetState]);
        b.says(state(Config::default(), PLAIN)); assert_eq!(b.take(), [ToEngine::SetConfig(seen())]); assert!(b.s.says("Drag the icon next to the clock so that one click is enough"));
        b.says(state(Config::default(), PLAIN)); b.says(state(seen(), PLAIN)); assert_eq!(b.take(), []); assert!(b.s.says("Drag the icon"), "it stays until the user has read it");
        b.s.click(Is::Button, "Done"); assert!(!b.s.says("Drag the icon")); assert!(!Bench::ready().s.says("Drag the icon"));
    }

    const RECORD: &str = "Record another on/off shortcut";
    #[test] fn recording_a_shortcut() {
        let b = Bench::ready(); assert_eq!(b.s.ui.get_toggle(), Shortcut { signs: "⌃⌥⌘".into(), key: "Esc".into(), words: "Control Option Command Esc".into() });
        b.s.click(Is::Button, RECORD); assert_eq!(b.take(), [ToEngine::RecordChord]); assert!(b.s.says("Press the new shortcut now. Esc cancels."));
        b.answers(FromEngine::Rejected(ConfigError::UnsafeToggle)); assert!(b.s.says(REFUSED)); assert!(b.s.says("Press the new shortcut now"), "it goes on listening");
        let toggle: Chord = "ctrl+cmd+f5".parse().unwrap();
        b.answers(FromEngine::Recorded(Some(toggle))); assert_eq!(b.take(), [ToEngine::SetConfig(Config { toggle, ..seen() })]); assert!(!b.s.says(REFUSED) && !b.s.says("Press the new"));
        assert_eq!(b.s.ui.get_toggle().key, "F5");
    }
    #[test] fn a_recording_ends_without_a_shortcut() {
        let b = Bench::ready(); let runs = || b.s.says("Press the new shortcut now");
        b.s.click(Is::Button, RECORD); b.answers(FromEngine::Recorded(None)); assert!(!runs());
        b.s.click(Is::Button, RECORD); b.take(); b.s.click(Is::Button, "Cancel recording"); assert!(!runs()); assert_eq!(b.take(), [ToEngine::CancelRecord]);
        b.s.click(Is::Button, RECORD); b.take(); b.page("About"); assert_eq!(b.take(), [ToEngine::CancelRecord]); b.page("General"); assert!(!runs());
        b.s.click(Is::Button, RECORD); b.s.wait(5000); b.s.click(Is::Button, "Cancel recording"); b.s.click(Is::Button, RECORD); b.s.wait(7000); assert!(runs(), "the end of the first is not the end of the second"); b.s.wait(5000); assert!(!runs());
        b.s.click(Is::Button, RECORD); b.says(State { enabled: false, ..state(seen(), PLAIN) }); assert!(!runs());
        b.take(); b.answers(FromEngine::Recorded(Some("ctrl+cmd+f5".parse().unwrap()))); assert_eq!(b.take(), [], "nobody asked");
    }
    #[test] fn a_shortcut_that_is_taken_is_refused_here_too() {
        let b = Bench::ready(); for bad in ["cmd+c", "ctrl+cmd+q"] { b.s.click(Is::Button, RECORD); b.take(); b.answers(FromEngine::Recorded(Some(bad.parse().unwrap()))); assert_eq!(b.take(), []); assert!(b.s.says(REFUSED)); }
        assert_eq!(b.s.ui.get_toggle().key, "Esc");
    }

    const LOGIN: &str = "Start at login as administrator";
    #[test] fn start_at_login_refused() {
        let b = Bench::ready(); assert!(b.s.ui.get_login_about().contains("Shortcuts do not work in apps that run as administrator"));
        b.s.click(Is::Switch, LOGIN); assert_eq!(b.did(), [Did::Install]); assert!(b.is_on(LOGIN)); assert_eq!(b.s.find(Is::Switch, LOGIN).unwrap().accessible_enabled(), Some(false)); assert_eq!(b.take(), []);
        b.says(state(seen(), PLAIN)); assert!(b.is_on(LOGIN), "still asking");
        b.hear(News::Installed(false)); assert!(!b.is_on(LOGIN)); assert!(b.s.says("Nothing was changed")); assert_eq!(b.did(), []);
    }
    /// The installer has ended the copy that ran, and then something went wrong. The Mac keys must come back.
    #[test] fn a_failed_installation_starts_the_app_again() {
        let b = Bench::ready(); b.s.click(Is::Switch, LOGIN); b.did(); b.gone(); b.alone(3000);
        b.hear(News::Installed(false)); assert_eq!(b.did(), [Did::Start]);
        b.s.wait(500); assert_eq!(b.did(), [Did::Connect(b.id())]); b.connected(); b.says(state(seen(), PLAIN)); assert_eq!(b.s.ui.get_stage(), Stage::Ready); assert!(!b.is_on(LOGIN) && !b.s.ui.get_busy());
        assert!(b.s.says("started again as before, without start at login"), "until it is read"); b.s.click(Is::Button, "OK"); assert!(!b.s.says("The installation did not work"));
    }
    #[test] fn start_at_login_accepted() {
        let b = Bench::ready(); b.s.click(Is::Switch, LOGIN); b.did();
        b.gone(); assert_eq!(b.s.ui.get_stage(), Stage::Waiting); assert_eq!(b.alone(60_000), 120, "the user may take his time"); assert_eq!(b.s.ui.get_stage(), Stage::Waiting);
        b.hear(News::Installed(true)); b.connected(); b.says(State { elevated: true, ..state(seen(), Notes { start_at_login: true, ..PLAIN }) });
        assert_eq!(b.s.ui.get_stage(), Stage::Ready); assert!(b.is_on(LOGIN)); assert!(b.s.ui.get_login_about().contains("also work in apps that run as administrator")); assert_eq!(b.s.find(Is::Switch, LOGIN).unwrap().accessible_enabled(), Some(true));
    }
    #[test] fn the_new_copy_answers_before_the_installer_ends() {
        let b = Bench::ready(); b.s.click(Is::Switch, LOGIN); b.gone(); b.connected(); let on = state(seen(), Notes { start_at_login: true, ..PLAIN }); b.says(on); assert!(b.s.ui.get_login_busy()); b.take();
        b.hear(News::Installed(true)); assert_eq!(b.take(), [ToEngine::GetState]); b.says(on); assert!(!b.s.ui.get_login_busy() && b.is_on(LOGIN));
    }
    #[test] fn a_new_copy_that_never_answers() { let b = Bench::ready(); b.s.click(Is::Switch, LOGIN); b.gone(); b.hear(News::Installed(true)); b.alone(16_000); assert_eq!(b.s.ui.get_stage(), Stage::Gone); assert!(!b.s.ui.get_busy()) }
    #[test] fn turning_start_at_login_off() {
        let on = state(seen(), Notes { start_at_login: true, ..PLAIN });
        let b = Bench::ready(); b.says(on); b.s.click(Is::Switch, LOGIN); assert_eq!(b.take(), [ToEngine::DisableStartAtLogin]); assert!(!b.is_on(LOGIN)); b.says(state(seen(), PLAIN)); b.s.wait(6000); assert!(!b.s.says("could not be turned off"));
        let refused = |elevated| { b.says(State { elevated, ..on }); b.s.click(Is::Switch, LOGIN); b.says(State { elevated, ..on }); assert!(b.is_on(LOGIN)); b.s.wait(6000); assert!(b.s.says("could not be turned off")); b.s.says("runs without administrator rights") && b.s.says("uninstall it in Windows Settings > Apps") };
        assert!(refused(false)); assert!(!refused(true));
    }

    #[test] fn a_crash_that_is_over_in_a_moment_is_not_shown() {
        let b = Bench::ready(); b.gone(); b.alone(900); assert_eq!(b.s.ui.get_stage(), Stage::Ready); b.connected(); b.says(state(Config { quick_look: false, ..seen() }, PLAIN)); b.page("Explorer"); assert!(!b.is_on("Quick Look"));
    }
    #[test] fn not_running() {
        let b = Bench::ready(); b.gone(); let tries = b.alone(20_000); assert_eq!(tries, 30, "15 seconds"); assert!(b.s.says("MacButWindows is not running")); assert!(b.s.all(Is::Switch).is_empty());
        b.s.click(Is::Button, "Start"); assert_eq!(b.did.borrow()[..], [Did::Start, Did::Connect(b.id())]); assert!(b.s.find(Is::Button, "Starting…").is_some());
        b.alone(20_000); assert!(b.s.says("did not start")); assert!(b.s.find(Is::Button, "Start").is_some());
        b.s.click(Is::Button, "Start"); assert!(!b.s.says("did not start")); b.connected(); b.says(state(seen(), PLAIN)); assert_eq!(b.s.ui.get_stage(), Stage::Ready); assert!(!b.s.ui.get_busy());
    }
    /// The window was open while the app was uninstalled or updated, and its own file has another name since.
    #[test] fn start_after_uninstalling() {
        let (dir, own) = (Path::new(r"C:\Apps"), |name: &str| program(Path::new(r"C:\Apps").join(name), |p| { assert!(p.ends_with("MacButWindows.exe")); false })); let old = "MacButWindows.0123456789abcdef.old";
        assert_eq!(own("MacButWindows.exe"), Some(dir.join("MacButWindows.exe"))); assert_eq!(own("Renamed.exe"), Some(dir.join("Renamed.exe")), "a copy may have any name");
        assert_eq!(own(old), None); assert_eq!(program(dir.join(old), |_| true), Some(dir.join("MacButWindows.exe")), "after an update");
        let b = Bench::ready(); b.gone(); b.alone(20_000); b.s.click(Is::Button, "Start"); b.did(); b.hear(News::Uninstalled); assert!(b.s.says("MacButWindows was uninstalled.") && !b.s.ui.get_busy()); assert_eq!(b.s.ui.get_stage(), Stage::Gone);
        b.hear(News::NoEngine(b.id())); b.s.wait(20_000); assert_eq!(b.did(), []); assert!(b.s.says("MacButWindows was uninstalled."));
    }
    #[test] fn nobody_there_from_the_beginning() {
        let b = Bench::new(); assert_eq!(b.did(), [Did::Connect(1)]); assert_eq!(b.s.ui.get_stage(), Stage::Waiting);
        b.hear(News::NoEngine(1)); assert_eq!(b.s.ui.get_stage(), Stage::Gone); b.s.click(Is::Button, "Start"); b.s.wait(500); assert_eq!(b.did(), [Did::Start, Did::Connect(2)], "one try at a time");
    }
    #[test] fn late_news_from_an_old_connection() {
        let b = Bench::ready(); let old = b.id(); b.gone(); b.s.wait(500); assert_eq!(b.id(), old + 1); b.connected(); b.says(state(seen(), PLAIN));
        b.hear(News::Gone(old)); b.hear(News::NoEngine(old)); b.hear(News::Says(old, FromEngine::WrongBuild { running: 1 })); b.s.wait(2000); assert_eq!(b.s.ui.get_stage(), Stage::Ready); assert_eq!(b.id(), old + 1);
    }

    #[test] fn another_version_runs() {
        let b = Bench::new(); b.connected(); b.answers(FromEngine::WrongBuild { running: 7 }); b.did();
        assert!(b.s.says(&format!("Version 0.0.7 is running. Replace it with version {}?", version(BUILD)))); assert!(b.s.all(Is::ListItem).is_empty() && b.s.all(Is::Switch).is_empty(), "only the question");
        b.s.click(Is::Button, "Replace"); assert_eq!(b.did(), [Did::Replace(true)]); assert!(b.s.find(Is::Button, "Replacing…").is_some());
        b.gone(); b.s.wait(1000); assert_eq!(b.did(), [], "this was to be expected");
        b.hear(News::Replaced(true)); assert_eq!(b.s.ui.get_stage(), Stage::Waiting); b.connected(); b.says(state(seen(), PLAIN)); assert_eq!(b.s.ui.get_stage(), Stage::Ready);
    }
    /// The window was open while a newer version took the place of its own.
    #[test] fn a_newer_version_runs() {
        let b = Bench::ready(); b.gone(); b.connected(); b.answers(FromEngine::WrongBuild { running: BUILD + 1 }); b.did();
        assert!(b.s.says(&format!("Version {} is running now", version(BUILD + 1)))); assert!(b.s.find(Is::Button, "Replace").is_none()); assert!(!b.s.says("Replace it"));
        b.s.click(Is::Button, "Close"); assert!(!b.s.is_open()); assert_eq!(b.did(), []);
    }
    #[test] fn another_version_stays() {
        let b = Bench::new(); b.connected(); b.answers(FromEngine::WrongBuild { running: 7 }); b.s.click(Is::Button, "Replace"); b.hear(News::Replaced(false));
        b.connected(); b.answers(FromEngine::WrongBuild { running: 7 }); assert!(b.s.says("Version 0.0.7 is still running. Choose Replace again")); assert!(b.s.is_open()); b.s.click(Is::Button, "Cancel"); assert!(!b.s.is_open());
    }

    #[test] fn notes_in_words() {
        let b = Bench::ready(); let notes = |n: Notes| b.says(state(seen(), n)); let none = || [b.s.ui.get_general_notes(), b.s.ui.get_keyboard_notes(), b.s.ui.get_explorer_notes()].iter().all(|n| n.row_count() == 0); assert!(none());
        notes(Notes { not_saved: true, ..PLAIN }); assert!(b.s.says("Your changes will be lost when the app restarts"));
        notes(Notes { config_was_damaged: true, toggle_hotkey_taken: true, ..PLAIN }); assert!(b.s.says("config.bad.toml") && b.s.says("Another program uses the on/off shortcut too"));
        b.page("Keyboard"); notes(Notes { apple_keyboard: false, ..PLAIN }); assert!(b.s.says("No Apple keyboard")); notes(Notes { driver: Driver::KeyMagic2, ..PLAIN }); assert!(b.s.says("Another driver handles the top row"));
        b.page("Explorer"); notes(Notes { peek_running: true, ..PLAIN }); assert!(b.s.says("PowerToys Peek")); b.s.click(Is::Switch, "Quick Look"); assert!(!b.s.says("PowerToys Peek")); notes(PLAIN); assert!(none());
    }
    #[test] fn lines_for_other_programs_can_be_copied() {
        let lines: Vec<String> = rules::LIMITS.iter().map(|l| split_limit(l)).filter(|l| !l.1.is_empty()).map(|(text, lines)| { assert!(text.ends_with(':')); lines }).collect();
        assert_eq!(lines.len(), 2, "VS Code, Ubuntu"); assert_eq!(lines[0].lines().count(), 2); assert_eq!(lines[1], "\"\\e[1;5H\": unix-line-discard\n\"\\C-h\": backward-kill-word");
        let b = Bench::ready(); b.page("Shortcuts"); b.s.press(Key::Tab); b.s.press(Key::End); b.s.wait(1000); assert_eq!(b.s.all(Is::Button).len(), 2);
        for l in lines { b.s.all(Is::Button)[0].invoke_accessible_default_action(); b.s.wait(0); if b.s.copied() != l { b.s.all(Is::Button)[1].invoke_accessible_default_action(); b.s.wait(0) } assert_eq!(b.s.copied(), l); }
        assert!(b.s.find(Is::Button, "Copied").is_some()); b.s.wait(2500); assert!(b.s.find(Is::Button, "Copied").is_none());
    }
    #[test] fn folders_and_licences() {
        let b = Bench::ready(); b.page("Screenshots"); b.s.click(Is::Button, "Open folder"); b.page("About"); b.s.click(Is::Button, "Open log folder"); assert_eq!(b.did(), [Did::Open(Folder::Pictures), Did::Open(Folder::Logs)]);
        b.hear(News::Missing(Folder::Logs)); assert!(b.s.says("There is no log folder yet"));
        assert!(b.s.says("To uninstall, use Windows' list of installed apps.") && b.s.says(&format!("Version {}", version(BUILD))));
        b.s.click(Is::Button, "Show licences"); assert!(b.s.says("MIT License")); b.s.press(Key::Escape); assert!(!b.s.says("MIT License"));
    }

    #[test] fn signs_and_words() {
        let is = |c: &str, signs: &str, key: &str, words: &str| assert_eq!(shortcut(c.parse().unwrap()), Shortcut { signs: signs.into(), key: key.into(), words: words.into() });
        is("shift+cmd+4", "⇧⌘", "4", "Shift Command 4"); is("cmd+comma", "⌘", ",", "Command Comma"); is("cmd+`", "⌘", "`", "Command Backtick"); is("option+backspace", "⌥", "⌫", "Option Backspace");
        is("space", "", "Space", "Space"); is("cmd+c", "⌘", "C", "Command C"); is("ctrl+cmd+f12", "⌃⌘", "F12", "Control Command F12"); is("cmd+left", "⌘", "←", "Command Left arrow");
        for (chord, what) in rules::HELP.iter().flat_map(|g| g.1) { assert!(!shortcut(chord.parse().unwrap()).key.is_empty(), "{what}") }
        let b = Bench::ready(); assert_eq!(b.s.ui.get_pictures().row_count(), 6); assert_eq!(b.s.ui.get_help().row_count(), rules::HELP.len()); assert_eq!(b.s.ui.get_limits().row_count(), rules::LIMITS.len());
    }
    #[test] fn licences_are_readable() {
        assert_eq!(licence_line("| [adler2](https://github.com/oyvindln/adler2) | 2.0.1 | 0BSD OR MIT | MIT |").unwrap(), "adler2 2.0.1: MIT, https://github.com/oyvindln/adler2");
        assert_eq!(licence_line("|---|---|"), None); assert_eq!(licence_line("## MIT").unwrap(), "MIT"); assert_eq!(licence_line("").unwrap(), "");
        let all: Vec<String> = include_str!("../../../../THIRD-PARTY.md").lines().filter_map(licence_line).collect(); assert!(all.iter().any(|l| l.starts_with("slint 1.19.1: "))); assert!(all.iter().all(|l| !l.starts_with('|')), "every row of the table is understood");
    }
    #[test] fn versions() { assert_eq!([version(10203), version(100), version(1)], ["1.2.3", "0.1.0", "0.0.1"]) }

    const PAGES: [&str; 6] = ["General", "Keyboard", "Explorer", "Screenshots", "Shortcuts", "About"];
    #[test] fn a_screen_reader_can_name_every_control() {
        let b = Bench::new(); b.connected(); b.says(state(Config::default(), PLAIN));
        for page in PAGES {
            b.page(page);
            for role in [Is::Button, Is::Switch, Is::RadioGroup, Is::RadioButton, Is::Combobox, Is::ListItem, Is::List, Is::Groupbox] { for e in b.s.all(role) { assert!(e.accessible_label().is_some_and(|l| !l.is_empty()), "{role:?} on page {page}") } }
            assert_eq!(b.s.all(Is::ListItem).iter().filter(|i| i.accessible_item_selected() == Some(true)).map(|i| i.accessible_label().unwrap().to_string()).collect::<Vec<_>>(), [page]);
        }
        b.page("General"); b.s.find(Is::Switch, "MacButWindows").unwrap().invoke_accessible_default_action(); assert!(b.take().contains(&ToEngine::SetEnabled(false)));
    }
    #[test] fn the_keyboard_is_enough() {
        let b = Bench::ready(); b.s.press(Key::DownArrow); assert_eq!(b.s.ui.get_page(), 1, "the list of pages has the focus at first"); b.s.press(Key::UpArrow); b.s.press(Key::UpArrow); assert_eq!(b.s.ui.get_page(), 0); b.s.press(Key::DownArrow);
        b.s.press(Key::Tab); // the page itself, to scroll it
        b.s.press(Key::Tab); b.s.press(Key::DownArrow); b.s.press(Key::DownArrow); b.s.press(Key::Return); assert_eq!(b.driver(), "Magic Utilities"); b.s.press(Key::DownArrow); b.s.press(Key::UpArrow); b.s.press(Key::Return); assert_eq!(b.driver(), "Automatic"); b.take();
        b.s.press(Key::Tab); b.s.press(Key::Space); assert_eq!(b.take(), [ToEngine::SetConfig(Config { top_row: TopRow::Function, ..seen() })]);
        b.s.press(Key::Tab); b.s.press(Key::RightArrow); b.s.press(Key::RightArrow); b.s.press(Key::RightArrow); assert_eq!(b.chosen(), ["Off"]); b.s.press(Key::LeftArrow); assert_eq!(b.chosen(), ["Left only"]);
        b.s.press(Key::Tab); b.s.press(Key::Return); assert!(!b.is_on("Mac keys for moving in text"));
    }
    #[test] fn a_long_page_scrolls_with_the_keyboard() {
        let b = Bench::ready(); b.page("Shortcuts"); let top = || b.s.find(Is::Groupbox, "Copy").map(|e| e.absolute_position().y); let before = top().unwrap();
        b.s.press(Key::Tab); b.s.press(Key::PageDown); b.s.wait(1000); assert!(top().is_none_or(|y| y < before)); b.s.press(Key::Home); b.s.wait(1000); assert_eq!(top(), Some(before));
    }

    /// Draws every page for a person to look at: `MBW_PICTURES=folder cargo test pictures -- --ignored`
    #[test] #[ignore] fn pictures_of_the_settings() {
        let dir = picture_folder();
        for scale in [1., 1.25, 1.5] {
            let b = Bench::sized(scale);
            for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
                b.s.ui.set_colors(scheme);
                let shot = |name: &str| { b.s.wait(400); b.s.picture(&dir.join(format!("{name}-{theme}-{}.png", (scale * 100.) as u32))) };
                b.connected(); b.answers(FromEngine::WrongBuild { running: 7 }); shot("other");
                b.says(state(Config::default(), Notes { not_saved: true, ..PLAIN })); b.page("General"); shot("first");
                b.app.borrow_mut().welcome = false; b.says(state(seen(), PLAIN)); shot("general"); b.s.click(Is::Button, RECORD); b.answers(FromEngine::Rejected(ConfigError::UnsafeToggle)); shot("recording"); b.answers(FromEngine::Recorded(None));
                for page in &PAGES[1..] { b.page(page); shot(&page.to_lowercase()) }
                b.s.click(Is::Button, "Show licences"); shot("licences"); b.page("Keyboard"); for _ in 0..3 { b.s.press(Key::Tab) } shot("focus");
                for (name, driver_integration, driver) in [("found", DriverIntegration::Auto, Driver::MagicUtilities), ("missing", DriverIntegration::MagicUtilities, Driver::None), ("ignored", DriverIntegration::Off, Driver::MagicUtilities)] { b.says(state(Config { driver_integration, ..seen() }, Notes { driver, ..PLAIN })); shot(&format!("driver-{name}")) }
                b.s.click(Is::Combobox, driver::TITLE); b.s.press(Key::UpArrow); shot("dropdown"); b.s.press(Key::Escape); b.gone(); b.alone(3000); shot("gone"); b.s.wait(500);
            }
        }
        let b = Bench::with((640., 420.), 1.); // the smallest window
        b.connected(); b.says(state(Config::default(), Notes { not_saved: true, toggle_hotkey_taken: true, config_was_damaged: true, ..PLAIN }));
        let shot = |name: &str| { b.s.wait(400); b.s.picture(&dir.join(format!("small-{name}.png"))) }; for page in PAGES { b.page(page); shot(&page.to_lowercase()) }
        b.page("Shortcuts"); b.s.press(Key::Tab); b.s.press(Key::End); b.s.wait(1000); shot("limits"); b.page("General"); b.says(State { enabled: false, ..state(seen(), PLAIN) }); shot("off");
    }
}
