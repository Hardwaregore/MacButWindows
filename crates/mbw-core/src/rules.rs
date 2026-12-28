//! The default shortcut table. One place, so the engine, the tests and the settings page cannot disagree.
use crate::cmd::{Cmd, QuickLookOp};
use crate::config::{Config, OptionChars};
use crate::context::{AppKind, Env, Place};
use crate::driver::{Driver, DriverChords, Integration};
use crate::key::{Chord, KeyEvent, Mods, Vk, vk};

/// Modifiers of the keys we SEND. These are Windows modifiers, not the user's.
pub const C: u8 = 1; pub const A: u8 = 2; pub const S: u8 = 4; pub const W: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Combo { pub mods: u8, pub vk: Vk, pub times: u8 }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act { Drop, Send(Combo), Send2(Combo, Combo), Do(Cmd), Switcher { back: bool }, Cycle { back: bool } }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hit { pub act: Act, pub repeat: bool }

/// Which of the bare F-keys are ours. `DriverOwned`: another driver already remaps the row, we only do F3 and F4. `Function`: none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row { Media, DriverOwned, Function }

/// Compact settings for the hook thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rules { pub toggle: Chord, pub row: Row, /** What the key chords of Magic Utilities do. */ pub chords: DriverChords, /** Insert is the Eject key. */ pub eject: bool, pub option_chars: OptionChars, pub text_nav: bool, /** cmd+click and cmd+scroll. */ pub mouse: bool, pub finder: bool, pub quick_look: bool, pub screenshots: bool, /** shift+cmd+5. Windows takes that picture, so it needs no helper. */ pub snip: bool }
impl Rules {
    /// `apple_keyboard`: one is connected, or we could not find out. `driver`: what `devices::look` found on it. The dropdown is applied here (`Integration`).
    /// `agent`: the helper is connected. Without it Space is left to Windows, and the screenshot shortcuts do nothing.
    pub fn new(c: &Config, apple_keyboard: bool, driver: Driver, agent: bool) -> Rules {
        let i = Integration::new(c, apple_keyboard, driver);
        Rules { toggle: c.toggle, row: i.row, chords: i.chords, eject: i.hears_eject() && c.insert_is_eject, option_chars: c.option_chars, text_nav: c.text_navigation, mouse: c.command_mouse, finder: c.finder_keys, quick_look: c.quick_look && agent, screenshots: c.screenshots && agent, snip: c.screenshots }
    }
}

const fn k(mods: u8, vk: Vk) -> Combo { Combo { mods, vk, times: 1 } }
const fn rep(c: Combo) -> Option<Hit> { Some(Hit { act: Act::Send(c), repeat: true }) }
const fn once(c: Combo) -> Option<Hit> { Some(Hit { act: Act::Send(c), repeat: false }) }
const fn rep2(a: Combo, b: Combo) -> Option<Hit> { Some(Hit { act: Act::Send2(a, b), repeat: true }) }
const fn run(c: Cmd) -> Option<Hit> { Some(Hit { act: Act::Do(c), repeat: false }) }
const fn cmd_repeat(c: Cmd) -> Option<Hit> { Some(Hit { act: Act::Do(c), repeat: true }) }
pub const DROP: Hit = Hit { act: Act::Drop, repeat: false };

const CMD: Mods = Mods::CMD; const CTRL: Mods = Mods::CTRL; const OPT: Mods = Mods::OPT; const SHIFT: Mods = Mods::SHIFT; const NONE: Mods = Mods::NONE;

/// After these two Explorer opens a rename box.
pub const RENAME: Combo = k(0, vk::F2);
pub const NEW_FOLDER: Combo = k(C | S, Vk(b'N'));
pub const TASK_VIEW: Combo = k(W, vk::TAB);
pub const START: Combo = k(0, vk::LWIN);
/// The bar of Windows' own Snipping Tool.
pub const SNIP: Combo = k(W | S, Vk(b'S'));

/// None: the key is not ours and must reach Windows unchanged. Only called for key-downs of non-modifier keys. Eject and Clear have their own tables below.
pub fn lookup(r: &Rules, mods: Mods, ev: &KeyEvent, env: &mut impl Env) -> Option<Hit> {
    let typed = digit(ev);
    if mods.has(CMD) { return Some(command(r, mods, &typed, env).unwrap_or(DROP)) } // Command never leaks a plain key
    if typed.vk != ev.vk { // Num Lock is off
        let c = if mods.has(CTRL) { C } else { 0 };
        return if mods.has(OPT) { once(k(A | c, typed.vk)) } else { rep(k(c, typed.vk)) }; // an Alt code. Under its other name the 4 would be Alt+Left, which leaves a web page
    }
    if mods.has(OPT) { return option(r, mods, ev, env) }
    if mods.has(CTRL) { return control(r, mods, ev, env) }
    plain(r, mods, ev, env)
}

fn plain(r: &Rules, mods: Mods, ev: &KeyEvent, env: &mut impl Env) -> Option<Hit> {
    if ev.vk == vk::CLEAR && ev.scan == 0x59 && !ev.extended { return rep(k(0, vk::PLUS)) } // Apple keypad "="; shift stays as it is
    if mods != NONE { return None }
    match ev.vk {
        vk::RETURN if r.finder && !ev.extended && matches!(env.place(), Place::Items | Place::Desktop) => once(RENAME),
        vk::SPACE if r.quick_look && matches!(env.place(), Place::Items | Place::Desktop) => run(Cmd::QuickLook(QuickLookOp::Toggle)),
        _ => top_row(r, ev.vk, false),
    }
}

/// What Eject does. It arrives as Insert. None: nothing at all, and Insert does not reach the program either.
pub fn eject(mods: Mods) -> Option<Cmd> {
    const DISPLAYS: Mods = Mods::CTRL.or(Mods::SHIFT); const SLEEP: Mods = Mods::OPT.or(Mods::CMD);
    match mods { NONE => Some(Cmd::EjectDrives), CTRL => Some(Cmd::PowerDialog), DISPLAYS => Some(Cmd::DisplaysOff), SLEEP => Some(Cmd::Sleep), _ => None }
}
/// What Clear sends. It arrives as Num Lock. Shift makes no difference, and with any other modifier it does nothing.
pub fn clear(mods: Mods, env: &mut impl Env) -> Option<Combo> {
    if !mods.without(SHIFT).is_empty() { return None }
    Some(k(0, match env.app() {
        AppKind::Calculator => vk::ESC,
        AppKind::Excel if !is_list(env.place()) && env.place() != Place::Menu => vk::DELETE, // empties the cells. In a list it could remove an entry
        AppKind::Firefox | AppKind::Chromium if env.place() != Place::Menu && env.sheet() => vk::DELETE, // Google Sheets ignores Clear
        _ => vk::CLEAR,
    }))
}

/// The number pad types digits on every keyboard, whatever Num Lock says: an Apple keyboard has no lamp for it, and a Mac has no Num Lock at all.
/// Returns the event with the name of the digit if Windows took the key for a cursor key.
pub fn digit(ev: &KeyEvent) -> KeyEvent {
    let vk = if !ev.extended && matches!(ev.vk.0, 0x21..=0x28 | 0x2D | 0x2E | 0x0C) { keypad(ev.scan) } else { None };
    KeyEvent { vk: vk.unwrap_or(ev.vk), ..*ev }
}
/// Where on the number pad a key sits that Windows calls by two names: a digit or a cursor key, Num Lock or (with Control) Pause.
pub fn pad_place(ev: &KeyEvent) -> Option<usize> {
    let there = if ev.scan == 0x45 { matches!(ev.vk, vk::NUM_LOCK | vk::PAUSE) } else { !ev.extended && keypad(ev.scan).is_some() };
    there.then(|| ev.scan as usize - 0x45)
}
pub const PAD_PLACES: usize = 0x53 - 0x45 + 1;
fn keypad(scan: u8) -> Option<Vk> {
    Some(Vk(match scan { 0x52 => 0x60, 0x4F => 0x61, 0x50 => 0x62, 0x51 => 0x63, 0x4B => 0x64, 0x4C => 0x65, 0x4D => 0x66, 0x47 => 0x67, 0x48 => 0x68, 0x49 => 0x69, 0x53 => 0x6E, _ => return None }))
}

fn top_row(r: &Rules, key: Vk, fine: bool) -> Option<Hit> {
    if r.row == Row::Function { return None }
    let (step, taps) = if fine { (1, 1) } else { (4, 3) }; // Windows moves the volume 2 % per tap, a Mac about 6 %
    match key {
        vk::F3 if !fine => return once(TASK_VIEW),
        vk::F4 if !fine => return once(START),
        _ if r.row == Row::DriverOwned => return None,
        _ => {}
    }
    match key {
        vk::F1 => cmd_repeat(Cmd::Brightness(-step)),
        vk::F2 => cmd_repeat(Cmd::Brightness(step)),
        vk::F11 => rep(Combo { mods: 0, vk: vk::VOL_DOWN, times: taps }),
        vk::F12 => rep(Combo { mods: 0, vk: vk::VOL_UP, times: taps }),
        _ if fine => None,
        vk::F7 => once(k(0, vk::PREV_TRACK)),
        vk::F8 => once(k(0, vk::PLAY_PAUSE)),
        vk::F9 => once(k(0, vk::NEXT_TRACK)),
        vk::F10 => once(k(0, vk::VOL_MUTE)),
        _ => None,
    }
}

/// Lists of files. Finder keys work here.
fn is_files(p: Place) -> bool { matches!(p, Place::Items | Place::Desktop | Place::DialogItems | Place::Tree) }
/// Nothing that selects and deletes may be sent here.
fn is_list(p: Place) -> bool { is_files(p) || p == Place::List }

fn option(r: &Rules, mods: Mods, ev: &KeyEvent, env: &mut impl Env) -> Option<Hit> {
    if mods == OPT.or(SHIFT) && let Some(h) = top_row(r, ev.vk, true) { return Some(h) }
    if !r.text_nav || mods.has(CTRL) || !matches!(ev.vk, vk::LEFT | vk::RIGHT | vk::BACK | vk::DELETE) { return None }
    if env.app() == AppKind::OwnKeys { return None }
    let (s, place) = (if mods.has(SHIFT) { S } else { 0 }, env.place());
    if is_list(place) || place == Place::Menu { return None }
    let classic = place == Place::ClassicEdit;
    match ev.vk {
        vk::LEFT | vk::RIGHT => rep(k(C | s, ev.vk)),
        // Select, then Backspace: with nothing selected at the start of the text this does no damage.
        vk::BACK if s == 0 && classic => rep2(k(C | S, vk::LEFT), k(0, vk::BACK)),
        vk::BACK if s == 0 && env.app() == AppKind::Mintty => rep(k(C, Vk(b'W'))),
        vk::BACK if s == 0 => rep(k(C, vk::BACK)),
        vk::DELETE if s == 0 && classic => rep2(k(C | S, vk::RIGHT), k(0, vk::DELETE)),
        vk::DELETE if s == 0 => rep(k(C, vk::DELETE)),
        _ => None,
    }
}

fn control(r: &Rules, mods: Mods, ev: &KeyEvent, env: &mut impl Env) -> Option<Hit> {
    if !r.text_nav || !matches!(ev.vk.0, b'A' | b'E' | b'K') { return None }
    let (app, place) = (env.app(), env.place());
    if app.is_terminal() || matches!(app, AppKind::Excel | AppKind::OwnKeys) || (app == AppKind::Tool && place != Place::ClassicEdit) || is_list(place) || place == Place::Menu { return None }
    let s = if mods.has(SHIFT) { S } else { 0 };
    match ev.vk.0 {
        b'A' => rep(k(s, vk::HOME)),
        b'E' => rep(k(s, vk::END)),
        // Explorer's address box looks the same as its Gallery and Home lists, so there only the classic boxes count as text.
        b'K' if s == 0 && (place == Place::ClassicEdit || !matches!(app, AppKind::Mail | AppKind::Outlook | AppKind::Explorer | AppKind::Dialog)) => rep2(k(S, vk::END), k(0, vk::DELETE)),
        _ => None,
    }
}

fn command(r: &Rules, mods: Mods, ev: &KeyEvent, env: &mut impl Env) -> Option<Hit> {
    let rest = mods.without(CMD);
    let (shift, key) = (rest.has(SHIFT), ev.vk);
    let s = if shift { S } else { 0 };
    // 1. The same everywhere.
    match (key, rest) {
        (vk::TAB, NONE | SHIFT) => return Some(Hit { act: Act::Switcher { back: shift }, repeat: true }),
        (vk::GRAVE, NONE | SHIFT) => return Some(Hit { act: Act::Cycle { back: shift }, repeat: false }),
        (vk::SPACE, NONE) => return once(k(W, Vk(b'S'))),
        (vk::SPACE, CTRL) => return once(k(W, vk::PERIOD)),
        (vk::ESC, OPT) => return run(Cmd::ForceQuit),
        (Vk(b'Q'), CTRL) => return run(Cmd::Lock),
        (Vk(b'Q'), NONE) => return if env.app() == AppKind::Firefox { once(k(C | S, Vk(b'Q'))) } else { run(Cmd::QuitApp) },
        (Vk(b'Q'), _) => return None,
        (Vk(b'M'), NONE) => return run(Cmd::Minimize),
        (Vk(b'H'), NONE) => return run(Cmd::HideApp),
        (Vk(b'H' | b'M'), OPT) => return None, // hide or minimise all: not built, must not become Ctrl+Alt+H
        (Vk(b'F'), CTRL) => return match env.app() {
            AppKind::VisualStudio => once(k(A | S, vk::RETURN)), // F11 starts the program there, one step at a time
            AppKind::Excel => None, // F11 adds a sheet with a chart
            _ => once(k(0, vk::F11)),
        },
        (Vk(b'3'..=b'5'), _) if shift => {
            return match (key.0, rest.without(SHIFT)) { // never Ctrl+Shift+3 to 5: they would change cells in Excel and the view in Explorer
                (b'3', NONE | CTRL) if r.screenshots => run(Cmd::Shot { area: false, clipboard: true }),
                (b'4', NONE | CTRL | OPT) if r.screenshots => run(Cmd::Shot { area: true, clipboard: true }),
                (b'5', NONE) if r.snip => once(SNIP),
                _ => None,
            };
        }
        _ => {}
    }
    if rest.has(CTRL) { return None }
    let (app, place) = (env.app(), env.place());
    // 2. Finder keys. Checked before everything that could delete text or files.
    // Ctrl+D deletes files in every shell list, contacts and tasks in Outlook, and ends a shell. A Mac duplicates, or goes to the desktop folder.
    if key == Vk(b'D') && (is_list(place) || matches!(app, AppKind::Explorer | AppKind::Dialog | AppKind::Claude | AppKind::Mail | AppKind::Outlook)) { return None }
    if is_list(place) && key == vk::BACK && (rest != NONE || !r.finder || !matches!(place, Place::Items | Place::Desktop)) { return None } // never Shift+Delete, never on the tree
    if r.finder && is_files(place) {
        match (key, rest) {
            (vk::BACK, NONE) => return once(k(0, vk::DELETE)),
            (vk::DOWN, NONE) | (Vk(b'O'), NONE) if place != Place::Tree => return once(k(0, vk::RETURN)),
            (vk::UP, NONE) => return once(k(A, vk::UP)),
            (Vk(b'N'), SHIFT) => return once(NEW_FOLDER),
            (Vk(b'I'), NONE) if place != Place::DialogItems => return once(k(A, vk::RETURN)),
            _ => {}
        }
    }
    if rest == NONE && matches!(app, AppKind::Explorer | AppKind::Firefox | AppKind::Chromium) {
        match key {
            vk::LBRACKET => return rep(k(A, vk::LEFT)),
            vk::RBRACKET => return rep(k(A, vk::RIGHT)),
            vk::COMMA if app != AppKind::Chromium => return run(Cmd::AppSettings), // Chromium refuses chrome://settings from another program
            _ => {}
        }
    }
    if rest == SHIFT && matches!(key, vk::LBRACKET | vk::RBRACKET) {
        let left = key == vk::LBRACKET;
        let page = if left { vk::PGUP } else { vk::PGDN };
        return rep(match app { // Ctrl+Tab goes by last use in some of these, Page Up and Down go by position
            AppKind::CodeEditor | AppKind::Firefox | AppKind::Chromium => k(C, page),
            AppKind::VisualStudio => k(C | A, page),
            _ => k(if left { C | S } else { C }, vk::TAB),
        });
    }
    if app.is_terminal() { return terminal(r, app, rest, key) }
    // 3. Close.
    if key == Vk(b'W') && rest == NONE {
        use AppKind::*;
        return match app {
            Tabs | CodeEditor | Claude | Excel | Mail | Outlook | Firefox | Chromium | Explorer => once(k(C, Vk(b'W'))),
            VisualStudio => once(k(C, vk::F4)),
            _ => run(Cmd::CloseWindow), // the X button: works everywhere, and the program can still ask about unsaved work
        };
    }
    // 4. Copy and paste that are also right in an editor's built-in terminal.
    if matches!(app, AppKind::CodeEditor | AppKind::Claude | AppKind::VisualStudio) && rest == NONE {
        match key.0 { b'C' => return once(k(C, vk::INSERT)), b'V' => return rep(k(S, vk::INSERT)), _ => {} }
    }
    // 5. Text.
    if r.text_nav && !rest.has(OPT) && app != AppKind::OwnKeys {
        match key {
            vk::LEFT | vk::RIGHT | vk::UP | vk::DOWN if app == AppKind::Excel => return rep(k(C | s, key)),
            vk::LEFT => return rep(k(s, vk::HOME)),
            vk::RIGHT => return rep(k(s, vk::END)),
            vk::UP => return rep(k(C | s, vk::HOME)),
            vk::DOWN => return rep(k(C | s, vk::END)),
            // Outside a text field, select-and-delete would hit cells or a whole list of messages, and we cannot tell.
            vk::BACK if place == Place::Menu || app == AppKind::Excel || (matches!(app, AppKind::Mail | AppKind::Outlook | AppKind::Tool) && place != Place::ClassicEdit) => return None,
            vk::BACK if !shift => return rep2(k(S, vk::HOME), k(0, vk::BACK)),
            _ => {}
        }
    }
    if key == Vk(b'Z') && rest == SHIFT { return rep(if matches!(app, AppKind::OwnKeys | AppKind::JetBrains) { k(C | S, key) } else { k(C, Vk(b'Y')) }) }
    if key == Vk(b'F') && rest == NONE && app == AppKind::Outlook { return once(k(C, Vk(b'E'))) } // its search. Ctrl+F forwards the message
    // 6. Everything else: Command becomes Control.
    let a = if rest.has(OPT) { A } else { 0 };
    match key.0 {
        b'A'..=b'Z' => Some(Hit { act: Act::Send(k(C | s | a, key)), repeat: matches!(key.0, b'Z' | b'V' | b'G') }),
        0x70..=0x7B if a != 0 => None, // Ctrl+Alt+F4 is too close to Alt+F4
        b'0'..=b'9' | 0x70..=0x7B | 0x0D | 0xBC | 0xBE | 0xBF | 0xBA | 0xDE | 0xDC => once(k(C | s | a, key)),
        0xBB | 0xBD | 0x6B | 0x6D | 0x60 | 0xDB | 0xDD | 0x25..=0x28 => rep(k(C | s | a, key)),
        _ => None,
    }
}

/// An allow-list. Ctrl+letter means something destructive in most shells, so nothing is forwarded by default.
fn terminal(r: &Rules, app: AppKind, rest: Mods, key: Vk) -> Option<Hit> {
    let wt = app == AppKind::WindowsTerminal;
    if rest != NONE { return if wt && rest == SHIFT && matches!(key.0, b'T' | b'N' | b'W' | b'F' | b'P') { once(k(C | S, key)) } else { None } }
    match key {
        Vk(b'C') => return once(k(C, vk::INSERT)),
        Vk(b'V') => return rep(k(S, vk::INSERT)),
        Vk(b'W') if !wt => return run(Cmd::CloseWindow),
        Vk(b'N') if app == AppKind::Mintty => return once(k(A, Vk(0x71))),
        Vk(b'F') if app == AppKind::Mintty => return once(k(A, Vk(0x72))),
        vk::PLUS | vk::MINUS | vk::NUM_ADD | vk::NUM_SUB if wt || app == AppKind::Mintty => return rep(k(C, key)),
        Vk(b'0') if wt || app == AppKind::Mintty => return once(k(C, key)),
        _ => {}
    }
    if r.text_nav {
        match key {
            vk::LEFT => return rep(k(0, vk::HOME)),
            vk::RIGHT => return rep(k(0, vk::END)),
            vk::BACK => return rep(if app == AppKind::Mintty { k(C, Vk(b'U')) } else { k(C, vk::HOME) }), // here Ctrl+Home deletes to the line start
            vk::UP if wt => return once(k(C | S, vk::HOME)),
            vk::DOWN if wt => return once(k(C | S, vk::END)),
            _ => {}
        }
    }
    if !wt { return None }
    match key.0 {
        b'T' | b'N' | b'W' | b'F' | b'A' | b'K' => once(k(C | S, key)),
        b'1'..=b'9' => once(k(C | A, key)),
        0xBC => once(k(C, key)),
        _ => None,
    }
}

/// For the Shortcuts page. Chord text uses the config syntax; the page draws it with Mac symbols.
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    ("Editing", &[("cmd+c", "Copy"), ("cmd+v", "Paste"), ("cmd+x", "Cut"), ("cmd+z", "Undo"), ("shift+cmd+z", "Redo"), ("cmd+a", "Select all"), ("cmd+s", "Save"), ("cmd+f", "Find")]),
    ("Moving in text", &[("cmd+left", "Start of line"), ("cmd+right", "End of line"), ("cmd+up", "Top of document"), ("cmd+down", "End of document"), ("option+left", "Previous word"), ("option+right", "Next word"), ("option+backspace", "Delete word"), ("cmd+backspace", "Delete to start of line"), ("ctrl+a", "Start of line"), ("ctrl+e", "End of line"), ("ctrl+k", "Delete to end of line")]),
    ("Apps and windows", &[("cmd+tab", "Switch apps"), ("cmd+`", "Next window of this app"), ("cmd+q", "Quit"), ("cmd+w", "Close"), ("cmd+m", "Minimise"), ("cmd+h", "Hide"), ("ctrl+cmd+f", "Full screen"), ("cmd+comma", "Settings of this app"), ("option+cmd+esc", "Force Quit")]),
    ("Files", &[("return", "Rename"), ("cmd+o", "Open"), ("cmd+down", "Open"), ("cmd+up", "Enclosing folder"), ("cmd+backspace", "Move to Recycle Bin"), ("shift+cmd+n", "New folder"), ("cmd+i", "Properties"), ("cmd+[", "Back"), ("cmd+]", "Forward"), ("space", "Quick Look")]),
    ("System", &[("cmd+space", "Search"), ("ctrl+cmd+space", "Emoji"), ("ctrl+cmd+q", "Lock"), ("shift+cmd+3", "Copy picture of the screen with the pointer"), ("shift+cmd+4", "Copy picture of an area"), ("shift+cmd+5", "Snipping Tool"), ("ctrl+shift+cmd+3", "Copy picture of the screen with the pointer"), ("ctrl+shift+cmd+4", "Copy picture of an area"), ("option+shift+cmd+4", "Copy picture of an area")]),
];

/// Shown below the list. Things a hook cannot do better, in the user's words.
pub const LIMITS: &[&str] = &[
    "cmd+L locks the PC. Windows does this before any app can stop it.",
    "In Task Manager and other programs that run as administrator, shortcuts work only with \"Start at login as administrator\".",
    "In a picture list or other list that is not a text box, ctrl+K may mark the rest of the list and press Delete.",
    "MacButWindows does not see what you select with the mouse. To delete that, press Backspace alone: cmd+Backspace and ctrl+K may delete other text.",
    "cmd+Q and cmd+W close a running game at once. Switch MacButWindows off while you play (ctrl+option+cmd+Esc).",
    "In Chrome, Edge and Brave cmd+comma does nothing: the browser lets no other program open its settings.",
    "VS Code and Claude: we cannot see whether the cursor is in the editor or in the terminal. In their terminals cmd+Z, ctrl+K and cmd+Backspace act as in the editor. In VS Code's terminal cmd+D also ends the shell if the line is empty.",
    "VS Code: to copy and paste files in its file list with cmd+C and cmd+V, add to keybindings.json: { \"key\": \"ctrl+insert\", \"command\": \"filesExplorer.copy\", \"when\": \"filesExplorerFocus && !inputFocus\" }, { \"key\": \"shift+insert\", \"command\": \"filesExplorer.paste\", \"when\": \"filesExplorerFocus && !inputFocus\" }",
    "Ubuntu in Windows Terminal: for cmd+Backspace and option+Backspace, add these two lines to ~/.inputrc: \"\\e[1;5H\": unix-line-discard\n\"\\C-h\": backward-kill-word",
    "With Magic Utilities: if cmd and Tab go down at the very same moment, Task View opens instead of the app switcher. Its Mission Control key looks exactly like that.",
    "cmd+drag is a plain drag, so files are moved on the same drive but copied to another one, as always in Windows. To move them there as well, hold shift when you let go.",
    "option+shift+cmd+4 closes an open menu, because Option does. To picture a menu use shift+cmd+4.",
];
/// The table already uses this shortcut, so it cannot be the on/off switch. Tab cannot be in it at all: Magic Utilities' Launchpad key presses
/// Ctrl+Alt+Tab, and with cmd the quick chords of its Mission Control key could be mistaken for it.
pub fn is_taken(c: Chord) -> bool { c.key == vk::TAB || HELP.iter().flat_map(|p| p.1).any(|(s, _)| s.parse() == Ok(c)) }

#[cfg(test)]
mod tests {
    use super::*;
    use AppKind::*;
    const APPS: [AppKind; 20] = [Calculator, Normal, Tabs, Dialog, Tool, OwnKeys, WindowsTerminal, Console, Mintty, OtherTerminal, CodeEditor, Claude, VisualStudio, Excel, Mail, Outlook, Firefox, Chromium, Explorer, JetBrains];
    const PLACES: [Place; 8] = [Place::Items, Place::Desktop, Place::DialogItems, Place::Tree, Place::List, Place::Menu, Place::ClassicEdit, Place::Other];
    struct At(AppKind, Place);
    impl Env for At {
        fn place(&mut self) -> Place { self.1 } fn app(&mut self) -> AppKind { self.0 } fn focus_id(&mut self) -> u64 { 0 }
        fn sys_down(&self, _: Vk) -> bool { false } fn caps_lock(&self) -> bool { false } fn overlay_active(&self) -> bool { false } fn quick_look_open(&self) -> bool { false } fn recording(&self) -> bool { false }
        fn refuses_clicks(&mut self) -> bool { false } fn drag_distance(&self) -> (i32, i32) { (4, 4) } fn dragging(&mut self) -> bool { false } fn sheet(&mut self) -> bool { assert!(matches!(self.0, Firefox | Chromium), "titles are read only in browsers"); false }
    }
    fn hit(m: u8, k: Vk, a: AppKind, p: Place) -> Option<Hit> {
        lookup(&Rules::new(&Config::default(), true, Driver::None, true), Mods(m), &KeyEvent { vk: k, scan: 0, extended: false, down: true, time_ms: 0, at_us: 0 }, &mut At(a, p))
    }
    fn sent(h: Hit) -> Vec<Combo> { match h.act { Act::Send(a) => vec![a], Act::Send2(a, b) => vec![a, b], _ => vec![] } }

    /// Every key with every modifier in every app and place.
    #[test] fn nothing_dangerous_is_ever_sent() {
        for a in APPS { for p in PLACES { for m in 0..16u8 { for k in 1..=254u8 {
            let Some(h) = hit(m, Vk(k), a, p) else { assert!(m & Mods::CMD.0 == 0, "Command leaked a key"); continue };
            if let Act::Send2(..) = h.act { assert!(p == Place::ClassicEdit || (p == Place::Other && !matches!(a, Tool | Excel | OwnKeys) && !a.is_terminal()), "selects and deletes {:?}", (a, p, m, k)); }
            if let Act::Send2(_, Combo { vk: vk::DELETE, .. }) = h.act { assert!(p == Place::ClassicEdit || !matches!(a, Explorer | Dialog | Mail | Outlook), "Delete where a list may have the focus {:?}", (a, p, m, k)); }
            for c in sent(h) {
                let at = (a, p, m, k);
                assert!(!(c.mods == S && c.vk == vk::DELETE), "deletes for good {at:?}");
                assert!(!(c.mods & A != 0 && c.vk == Vk(0x73)), "Alt+F4 {at:?}");
                assert!(!(c.mods & W != 0 && !matches!(c.vk, vk::TAB | vk::PERIOD | Vk(b'S'))), "unknown Win shortcut {at:?}");
                if is_list(p) && c.vk == vk::DELETE { assert!(is_files(p)); assert_eq!((m, k, c.mods), (Mods::CMD.0, vk::BACK.0, 0), "deletes files {at:?}"); }
                if is_list(p) || matches!(a, Explorer | Dialog | Claude | Mail | Outlook) { assert!(!(c.mods == C && c.vk == Vk(b'D')), "Ctrl+D deletes files {at:?}"); }
                if matches!(a, Mail | Outlook) { assert!(c.vk != Vk(b'D'), "Ctrl+Shift+D deletes a conversation {at:?}"); }
                if a.is_terminal() && m & Mods::CMD.0 != 0 && c.mods == C { assert!(!matches!(c.vk.0, b'A'..=b'T' | b'V'..=b'Z'), "control character in a shell {at:?}"); }
            }
        } } } }
    }
    #[test] fn command_w_always_closes_something() {
        for a in APPS { let h = hit(Mods::CMD.0, Vk(b'W'), a, Place::Other).unwrap(); assert!(h.act == Act::Do(Cmd::CloseWindow) || matches!(sent(h)[..], [Combo { vk: Vk(b'W') | vk::F4, .. }]), "{a:?}"); }
        for e in ["taskmgr.exe", "photos.exe", "discord.exe", "nvidia app.exe", "macbutwindows.exe"] { assert_eq!(hit(Mods::CMD.0, Vk(b'W'), crate::context::classify_app("x", e), Place::Other).unwrap().act, Act::Do(Cmd::CloseWindow)); }
    }
    /// Which bare F-keys are ours, for every dropdown choice, driver and position of the switch. With Magic Utilities fn+F3 must stay F3.
    #[test] fn bare_f_keys_with_every_driver() {
        use crate::config::{DriverIntegration, TopRow};
        for driver_integration in [DriverIntegration::Auto, DriverIntegration::MagicUtilities, DriverIntegration::Off] { for top_row in [TopRow::Media, TopRow::Function] { for driver in [Driver::None, Driver::Other, Driver::KeyMagic2, Driver::MagicUtilities] { for apple in [true, false] {
            let r = Rules::new(&Config { driver_integration, top_row, ..Config::default() }, apple, driver, true);
            let ours: Vec<u8> = (1..=19).filter(|n| lookup(&r, NONE, &KeyEvent { vk: Vk(0x6F + n), scan: 0, extended: false, down: true, time_ms: 0, at_us: 0 }, &mut At(Normal, Place::Other)).is_some()).collect();
            let want: &[u8] = match (driver_integration, driver) {
                _ if !apple || top_row == TopRow::Function => &[],
                (DriverIntegration::MagicUtilities, _) | (DriverIntegration::Auto, Driver::MagicUtilities) => &[],
                (DriverIntegration::Auto, Driver::Other | Driver::KeyMagic2) => &[3, 4],
                _ => &[1, 2, 3, 4, 7, 8, 9, 10, 11, 12],
            };
            assert_eq!(ours, want, "{driver_integration:?} {top_row:?} {driver:?} {apple}");
            for insert_is_eject in [true, false] { assert_eq!(Rules::new(&Config { driver_integration, top_row, insert_is_eject, ..Config::default() }, apple, driver, true).eject, insert_is_eject && apple && driver == Driver::MagicUtilities && driver_integration != DriverIntegration::Off, "{driver_integration:?} {driver:?} {apple}"); }
        } } } }
    }
    #[test] fn tab_is_never_part_of_the_on_off_shortcut() { for m in 0..16 { assert!(is_taken(Chord { mods: Mods(m), key: vk::TAB })); } }
    /// The eleven keys as Windows calls them with Num Lock off: scan code, cursor key, digit.
    const PAD: [(u8, Vk, u8); 11] = [(0x52, vk::INSERT, 0x60), (0x4F, vk::END, 0x61), (0x50, vk::DOWN, 0x62), (0x51, vk::PGDN, 0x63), (0x4B, vk::LEFT, 0x64), (0x4C, vk::CLEAR, 0x65), (0x4D, vk::RIGHT, 0x66), (0x47, vk::HOME, 0x67), (0x48, vk::UP, 0x68), (0x49, vk::PGUP, 0x69), (0x53, vk::DELETE, 0x6E)];
    /// On every keyboard, in every program and place. With Option it is a digit as well, for Windows' Alt codes, and Alt stays down.
    #[test] fn number_pad_types_digits_without_num_lock() {
        for apple in [true, false] { for a in APPS { for p in PLACES { for (scan, vk, d) in PAD { for m in 0..16u8 {
            let r = Rules::new(&Config::default(), apple, Driver::MagicUtilities, true); let m = Mods(m); let ev = KeyEvent { vk, scan, extended: false, down: true, time_ms: 0, at_us: 0 };
            let got = lookup(&r, m, &ev, &mut At(a, p));
            let want = if m.has(CMD) { lookup(&r, m, &KeyEvent { vk: Vk(d), ..ev }, &mut At(a, p)) } else if m.has(OPT) { once(k(if m.has(CTRL) { C | A } else { A }, Vk(d))) } else { rep(k(if m.has(CTRL) { C } else { 0 }, Vk(d))) };
            assert_eq!(got, want, "{a:?} {p:?} {m:?} {d}"); assert!(!sent(got.unwrap_or(DROP)).iter().any(|c| matches!(c.vk.0, 0x21..=0x2E | 0x0C)), "a digit moves the cursor or deletes");
            // The real cursor keys next to it, and the "=" of an Apple number pad.
            let real = KeyEvent { extended: true, ..ev }; assert_eq!((digit(&real), pad_place(&real)), (real, None)); if m == NONE { assert_eq!(lookup(&r, m, &real, &mut At(a, p)), None) }
        } } } } }
        let eq = KeyEvent { vk: vk::CLEAR, scan: 0x59, extended: false, down: true, time_ms: 0, at_us: 0 }; assert_eq!((digit(&eq), pad_place(&eq)), (eq, None)); assert_eq!(lookup(&Rules::new(&Config::default(), false, Driver::None, true), NONE, &eq, &mut At(Normal, Place::Other)).unwrap().act, Act::Send(k(0, vk::PLUS)));
        let mut places: Vec<_> = PAD.iter().map(|p| pad_place(&KeyEvent { scan: p.0, ..KeyEvent { vk: p.1, ..eq } }).unwrap()).collect(); places.push(pad_place(&KeyEvent { vk: vk::NUM_LOCK, scan: 0x45, extended: true, ..eq }).unwrap()); places.sort(); places.dedup(); assert!(places.len() == 12 && places[11] < PAD_PLACES);
    }
    #[test] fn eject_has_four_shortcuts() {
        let want = [(NONE, Cmd::EjectDrives), (CTRL, Cmd::PowerDialog), (CTRL.or(SHIFT), Cmd::DisplaysOff), (OPT.or(CMD), Cmd::Sleep)];
        for m in 0..16u8 { assert_eq!(eject(Mods(m)), want.iter().find(|w| w.0 == Mods(m)).map(|w| w.1), "{m}"); }
    }
    /// One key, never with a modifier. Delete only in Excel, and there never in a list or a menu.
    #[test] fn clear_in_every_app_and_place() {
        for a in APPS { for p in PLACES { for m in 0..16u8 {
            let want = match a { Calculator => vk::ESC, Excel if !is_list(p) && p != Place::Menu => vk::DELETE, _ => vk::CLEAR };
            assert_eq!(clear(Mods(m), &mut At(a, p)), matches!(Mods(m), NONE | SHIFT).then_some(k(0, want)), "{a:?} {p:?} {m}");
        } } }
    }
    /// Without the helper, or with the switch off, nobody takes the picture. Snipping Tool needs only the switch. The keys must not reach the program: Excel would change the cells, Explorer the view.
    #[test] fn screenshot_keys_do_nothing_when_nobody_takes_the_picture() {
        for r in [Rules::new(&Config::default(), true, Driver::None, false), Rules::new(&Config { screenshots: false, ..Config::default() }, true, Driver::None, true)] {
            for a in APPS { for p in PLACES { for m in (0..16).filter(|m| Mods(*m).has(CMD.or(SHIFT))) { for key in *b"345" {
                let want = if key == b'5' && r.snip && Mods(m) == CMD.or(SHIFT) { once(SNIP) } else { Some(DROP) };
                assert_eq!(lookup(&r, Mods(m), &KeyEvent { vk: Vk(key), scan: 0, extended: false, down: true, time_ms: 0, at_us: 0 }, &mut At(a, p)), want, "{a:?} {p:?} {m} {key}");
            } } } }
        }
    }
    /// The user's decision: every screenshot goes to the clipboard, and none makes a file.
    #[test] fn every_screenshot_is_copied() {
        for a in APPS { for p in PLACES { for m in (0..16).filter(|m| Mods(*m).has(CMD.or(SHIFT))) { for key in *b"345" {
            let want = match (key, Mods(m).without(CMD.or(SHIFT))) {
                (b'3', NONE | CTRL) => Act::Do(Cmd::Shot { area: false, clipboard: true }), (b'4', NONE | CTRL | OPT) => Act::Do(Cmd::Shot { area: true, clipboard: true }),
                (b'5', NONE) => Act::Send(Combo { mods: W | S, vk: Vk(b'S'), times: 1 }), _ => Act::Drop,
            };
            assert_eq!(hit(m, Vk(key), a, p), Some(Hit { act: want, repeat: false }), "{a:?} {p:?} {m} {key}");
        } } } }
    }
    #[test] fn every_shortcut_on_the_help_page_does_something() {
        for (page, list) in HELP { for (chord, what) in *list {
            let c: Chord = chord.parse().unwrap_or_else(|_| panic!("{chord}"));
            let (a, p) = if *page == "Files" { (Explorer, Place::Items) } else { (Normal, Place::Other) };
            assert!(hit(c.mods.0, c.key, a, p).is_some_and(|h| h != DROP), "{what}");
        } }
    }
}
