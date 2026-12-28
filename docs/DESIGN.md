# MacButWindows: design

Version 2, 2026-12-27; Quick Look (11.8, 11.9) as of 0.1.2, 2026-12-28. For the people (or agents) who build it. Read sections 1 to 6 before touching any file; after that you need only your own feature section, sections 14 and 15 and your row in section 17.

**Labels.** **[M]** measured on this PC. **[D]** documented, with a link or the source named. **[R]** reported by third parties, not checked here. **[B]** believed. **[P]** a choice made in this document. Anything about live hook behaviour is at best [D]: no hook was installed and no key was injected during research.

**State of the code.** Everything in this document except the parts marked "later" is written, joined and tested with pretend input (section 15). Version 0.1.1 has run here as the installed app, but **only the first live tests are done** (section 16). The large previews of 0.1.2 have been seen only by tests on a desktop that is never shown.

---

## 1. Decisions

### 1.1 What was decided and why

| # | Decision | Reason |
|---|---|---|
| 1 | One exe, several roles: guard, engine, agent, decoder, windows, installer | Parts that can crash or hang never share a process with the keyboard hook |
| 2 | The engine process contains no UI toolkit, no graphics driver, no file parsing | A UI toolkit (winit) registers raw keyboard input, which is reported to switch off a process's own hook while its window has focus [R] |
| 3 | The key engine is a pure state machine in `mbw-core` | It can be fuzzed. That has already found real stuck-key bugs |
| 4 | Context is read **inside** the hook callback, not cached from events | Whole focus check: 1.7 µs median, 80 µs worst of 20,000. App kind: 10 µs uncached, 0 cached, one outlier of 2 ms [M]. It is right for the moment of the key press. A program may still act later: section 6.5 handles the one case that matters, Explorer's rename box |
| 5 | Keys are sent from inside the callback, in one `SendInput` call | Keeps the order with the next physical key. PowerToys does the same [D, its source]. One project reports stalls when another hook sits in front [R]: live test 3, with a one-line fallback (section 9.3) |
| 6 | **Command is hidden** from Windows. **Option, Control and Shift pass through** | option+click and option+drag keep working. If the app dies, Windows' view of these keys is already right |
| 7 | Off means **unhooked** | Off cannot affect anything |
| 8 | No UI Automation anywhere | Up to 70 ms per call [M]. It can also switch Chromium apps and VS Code into screen-reader mode [B] |
| 9 | GDI for screen capture and for every window we draw ourselves. Slint only for Settings, Force Quit, Eject and Shut Down | GDI gave the same pixels as DXGI and WGC on the main monitor [M], needs no device, has no empty first frame. Cost: about 50 ms + 100 ms for the two monitors instead of 15 + 30 [M] |
| 10 | Custom app switcher, not a synthesised Alt+Tab | Alt+Tab switches windows. The user asked for apps |
| 11 | cmd+L locks the PC in version 1 (section 10) | The only fix changes a Windows security policy. The user has not been asked yet |
| 12 | No remapping of single shortcuts, only the on/off shortcut. No live reload of the settings file; the engine is its only writer | Not asked for |
| 13 | cmd+W closes the window, except in programs known to close a tab or document with Ctrl+W | Many programs ignore Ctrl+W, and then nothing would happen |
| 14 | Every "the keyboard is lent to X" flag runs out by itself after 2 or 3 s unless it is renewed | A lost message or a dead helper can never keep keys swallowed |

### 1.2 Corrections to the brief and to the research notes

- **There are two active monitors, not one**: 3440x1440 at 125 % (primary) and 3840x2160 at 150 %, placed to the left, so its coordinates are negative [M, twice]. Everything must work with N monitors, mixed scaling and negative coordinates.
- **The second, ordinary keyboard (VID 0461) must be plugged in before the first live test.** It was missing at first, and connected later on 2026-12-27 [M].
- **Num Lock is off at the moment** [M], so for Windows the Apple number pad moves the cursor instead of typing digits. Its Clear key is Num Lock for Windows. Section 7 makes every pad type digits either way, and 6.10 keeps Clear from switching Num Lock.
- `hook.md` hides Option from Windows, `shell.md` passes it through. **Pass-through wins** (decision 6). The menu problem this causes is solved in section 6.3.
- `hook.md` deletes with Ctrl+Shift+Left, **Delete**. With the cursor at the start of the text nothing is selected and Delete removes the wrong character. Use **Backspace** for deleting to the left.
- `app.md` suggests a raw-input watchdog in the engine. `hook.md` shows why that can disable the hook. **Do not register raw keyboard input in the engine.**
- **Ctrl+D deletes the selected file, in Explorer** [D] https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec **and very likely in every Open and Save dialog**: the shell's own key tables for its file list and its folder tree both bind Ctrl+D to the same command as Delete [M, read from `shell32.dll`; not tried live]. cmd+D does nothing in either.
- **Select-then-delete is dangerous where the focus is a list.** In a standard list Shift+End raised the selection from 1 to 7 items [M, own window]. In Task Manager Delete means "End task", in Registry Editor "Delete the selection" [M, read from the programs]. So it is sent only where nothing suggests a list (sections 7 and 8).
- **`MapVirtualKeyEx` does not say that arrows, Home, End, Page keys, Insert and Delete are extended keys** [M]. Without that flag they are the number pad's keys. The list is in `Vk::is_extended`: [D] https://learn.microsoft.com/en-us/windows/win32/inputdev/about-keyboard-input , plus the media keys, for which Windows' own table does say so [M].
- **A pipe handle opened for normal (synchronous) use cannot be written while another thread waits in a read on it.** Measured: the write hung until the read ended [M]. Both pipe ends must use overlapped I/O.

### 1.3 Interpretations of the user's decisions. Tell the user about these

| User decision | How it is built |
|---|---|
| Top row does the printed action | Only while an Apple keyboard is connected (or if we cannot find out). Other keyboards do not have these legends. A hook cannot tell which keyboard sent a key, so while both are connected the second one's F-keys do media too. With Magic Utilities its driver does the top row, unless the dropdown says Off (11.3) |
| "Use F1, F2, etc. as standard function keys" | As asked. In media mode F-keys with a modifier are still F-keys, so Alt+F4, Ctrl+F5 and Shift+F10 keep working. A **bare** F5, F6 or F13 to F19 works too; a bare F1 needs the switch. With Magic Utilities its driver decides before we see a key: fn+F1 is F1, and the switch is grey |
| Magic Utilities can be on or off | Dropdown "Work with Magic Utilities": Automatic, Magic Utilities, Off. Automatic follows what is installed, also while the app runs (11.3) |
| cmd+click and cmd+scroll | Like Ctrl+click and Ctrl+scroll. Control is down only for the instant of the event, so **cmd+drag is a plain drag**: files are moved on the same drive and copied to another one (6.9) |
| Battery level of the keyboard | In the tray and in settings. With Magic Utilities it comes from that program's log and can be hours old, so its time is shown (11.12) |
| Eject key | The user sets it to Insert in Magic Utilities. Then Insert lists USB drives and discs, and ctrl+Insert asks; only that dialog can restart or shut down the PC, and never by force. See 6.10 and 11.13. **The Insert key of every other keyboard does the same**, because a hook cannot tell which keyboard sent it: there ctrl+Insert opens that dialog instead of copying. The switch "Insert acts as Eject" turns it off |
| Clear (Num Lock) | On every keyboard: Esc in Calculator, Delete in Excel and Google Sheets, elsewhere Windows' own Clear key, which most programs ignore. It never switches Num Lock. **One exception we made**: in Excel, while a list or a menu has the focus, it is not Delete, which could remove an entry there |
| Number pads always type digits | On every keyboard, whatever Num Lock says, also without an Apple keyboard. So on an ordinary keyboard the pad cannot move the cursor while the app is on. With shift it types digits as well. With option too, and Alt stays down for Windows' Alt codes |
| Option characters everywhere | Everywhere except **Blender, games** and open classic menus. Blender is in use on this PC and needs Alt+letter; in games ctrl+A would become Home. There ctrl+A/E/K and text navigation are left alone too. On a Mac these programs also get the keys themselves. This is a fixed rule like the one for terminals, not a user-visible exclusion list. Question 2 in section 19 |
| cmd+W closes | A tab or document in browsers, editors, Explorer, Notepad and similar; the window everywhere else |
| Screenshots are copied, never saved | The user's decision after the first try (2026-12-27); before that shift+cmd+3 and 4 saved files. Two pictures do not fit on the clipboard, so shift+cmd+3 copies the monitor under the pointer. shift+cmd+5 opens Snipping Tool's bar, which saves by itself. The code that saves (11.7) and `Shot { clipboard: false }` are still there, but no shortcut uses them |
| Quick Look: contents big enough to read, the facts behind an info icon, folders as before (0.1.2) | Pictures, PDFs, text and films get a large window; kind, size and date show only while the pointer is on the icon (11.8). **Everything whose contents we cannot show keeps the card with its facts**: folders, several files, sound, files in the cloud, and also Word, Excel, PowerPoint and RTF, although the user said "documents". HTML and Markdown show their source. Page Up and Page Down belong to Explorer and go to another file; a PDF is scrolled with the mouse |
| Force Quit | Cannot end programs that run as administrator, says so, and points to Task Manager. The alternative is an elevated window or a pipe command that kills processes; neither is worth it |

What cannot be done better is written in the user's words in `rules::LIMITS` and shown on the Shortcuts page: cmd+L; administrator windows without the administrator start; ctrl+K in unknown lists; the built-in terminals of VS Code and Claude; VS Code's file list (with two lines for `keybindings.json`); cmd+Backspace and option+Backspace in an Ubuntu tab (with two lines for `~/.inputrc`); text selected with the mouse, which the hook does not see (6.2); cmd+Q and cmd+W in a running game; cmd+comma in Chromium browsers (11.10); open menus and option+shift+cmd+4; cmd and Tab at the very same moment with Magic Utilities (6.8); cmd+drag to another drive (6.9).

---

## 2. Processes and threads

```
Task Scheduler at sign-in (administrator)      or      double click (normal rights)
└─ MacButWindows.exe [--task]            GUARD    starts, watches and restarts the engine; cleans up after a crash
   └─ MacButWindows.exe --engine <h>     ENGINE   hook, tray, window commands, brightness, settings file, pipe server
        ╎ started with Explorer as parent, so always with normal rights
        ├╌ MacButWindows.exe --agent         AGENT     screenshots, Quick Look, settings of other apps; always running
        │   └─ MacButWindows.exe --decode …  DECODER   one per picture or open PDF, low rights, 10 s per answer
        ├╌ MacButWindows.exe --settings      Slint window, exits when closed
        ├╌ MacButWindows.exe --force-quit    Slint window, exits when closed
        ├╌ MacButWindows.exe --eject         Slint window, exits when closed
        └╌ MacButWindows.exe --power         Slint window, exits when closed
MacButWindows.exe --install | --uninstall    ask for administrator rights themselves (one UAC prompt), exit
```

`main.rs` picks the role before any toolkit, COM or window is touched. The resident role inside the full Slint exe costs 1.2 MB private memory against 0.9 MB for a bare exe [M], so one exe is enough.

### 2.1 Engine threads

| Thread | Does | Must not |
|---|---|---|
| **hook** (`THREAD_PRIORITY_TIME_CRITICAL`) | `WH_KEYBOARD_LL`, `WH_MOUSE_LL` while Command is held (9.1), message loop, engine, `SendInput`, on/off switching, 100 ms beat, notices desktop switches and administrator windows (9.2) | allocate, lock, log, use COM, call into other windows, wait |
| **main** | hidden top-level window: tray, menu, hotkey, session, power, device and display messages, brightness indicator, pipe events, routing to the agent, own 1 s beat | do slow work |
| **desk** | hidden window: app switcher, window cycling, quit, close, minimise, hide; `EVENT_SYSTEM_FOREGROUND` for the most-recently-used order | send messages to other windows (`PostMessage` and async calls only) |
| **bright** | the only thread that talks to monitors | |
| **media keys** | the brightness keys that Magic Utilities' driver sends as media keys (`consumer.rs`, 11.2). It waits for reports, for the end of a pause, or for `set` | have a file open while it is off |
| **pipe** threads | one reader and one writer per connection | act on a message: they post it to main |
| **log/store** | file writes as the desktop user | |

### 2.2 Agent threads

`main` (window thread: overlay, Quick Look window, pipe client), `select` (COM thread that knows Explorer), `battery` (asks for the battery level, 11.12; a question to the keyboard waits 2 s at most), and short-lived workers (encode, save, copy, decode, thumbnails, facts of a file). Only the worker of an open PDF stays, together with its decoder, until the preview shows something else or is closed. The agent exits when the pipe closes, which also removes any overlay.

### 2.3 Rules for passing work

- Every window thread runs `pump::run` with one `Handler` and ends it with `pump::quit`. Others reach it through a `Mailbox`, which never blocks.
- The hook hands out `Cmd` values (`Copy`). The router in `engine/mod.rs` is a plain `match` that posts to a mailbox or `try_send`s to **bright**. If a queue is full the command is dropped. That needs 256 waiting messages.
- **A pipe client cannot fill a mailbox.** Each connection has at most one event in it: the reader waits until main has dropped the event's `Ack`. The first version without this lost 374 of 378 other messages under a flood; now 0 of 564, with 137,000 pipe messages handled in the same 3 s [M, `pump.rs` and a pretend pipe].
- `pump` keeps timers and quitting alive under such a flood. Windows alone does not: it delivers `WM_TIMER` and `WM_QUIT` only when no posted message waits, and `run` hung in a test because of that [M].
- A handler is never re-entered. Anything with its own message loop (tray menu, `TrackPopupMenuEx`) must run **outside** the handler borrow: post yourself a message, call `tray::menu` from the outer level, then use `pump::with`.

### 2.4 Order at start

The user's identity comes from Explorer's process, and at sign-in Explorer may not run yet. The engine therefore starts in this order:
1. `harden_process(true)`, `shared::open`, main window, `main_beat_ms`.
2. `DesktopUser::find` every 500 ms until it answers. Until then **the keyboard stays plain Windows**: no hook with default settings, or a feature the user switched off would work for a moment after every sign-in.
3. `log::start`, `store::load`, `devices::look`.
4. The desk, brightness and media key threads. The hook's receiver needs the first two. Then `hook::register_toggle` and `Hook::start`, on or off as `shared.enabled` says.
5. `pipe::Server::start`, tray, `start_helper(Agent)`. Until the agent has said `Hello`, Space stays with Windows and the screenshot shortcuts do nothing, except shift+cmd+5, which needs no helper (`Rules::new(.., agent: false)`). As Ctrl+Shift+3 to 5 they would change cells in Excel and the view in Explorer.
6. If there is no settings file yet, `start_helper(Settings)`: the first-run page.

If the settings cannot be read within 30 s, the engine goes on with the defaults and does not save, so that it cannot overwrite them. It applies the file if it still arrives.

The guard allows 15 s for the **first main beat**, because a new exe's first run took up to 5.4 s here [M]. `beat_ms == 0` means "no hook yet" and is not an error.

---

## 3. Crates

All of these exist and build together here, debug and release [M].

| Crate | Version | Used by | Notes |
|---|---|---|---|
| `windows` | 0.62.2 | all | **The only Windows binding.** Slint brings the same version. Do not add `windows-sys` or 0.101 |
| `slint`, `slint-build` | =1.19.1 | app | winit backend, **software renderer only**. Pinned because `unstable-winit-030` is unstable. 5 MB private memory, 110 ms to first picture [M] |
| `serde`, `serde_json` | 1.0.230, 1.0.157 | core, win | pipe messages |
| `toml` | 1.2.3 | core | settings file |
| `png` | 0.18.1 | app | `Compression::Fast`: 8 to 29 ms for 3440x1440 [M] |
| `resvg` | 0.49.0 | app | SVG in the decoder, also packed (`svgz`). 0.49, not 0.51, because Slint already contains 0.49. `memmap-fonts`: the fonts of the PC are mapped, not read into memory |
| `winresource` | 0.1.34 | build | icon, manifest, version |
| `proptest` | 1.12.0 | tests | |
| `i-slint-backend-testing` | =1.19.1 | tests | headless UI tests |

Licences: Slint under its Royalty-free 2.0 licence, which requires the `AboutSlint` widget on an About page [D, licence file in the crate]. The rest is permissive: MIT, Apache-2.0, BSD, Zlib, Unicode, BSL, 0BSD, Unlicense or CC0 [M]. `Cargo.toml` says MIT for our code as a placeholder; the owner decides before publishing. Do not copy from MagicFn, Apple Peripherals or QL-Win/QuickLook (GPL), nor from repositories without a licence. PowerToys is MIT.

Release profile: `opt-level = "s"`, fat LTO, one codegen unit, `panic = "abort"`, stripped. At `opt-level = 3`: `mbw-core`, `mbw-win`, and the crates that write PNG files, which makes saving a screenshot twice as fast for 15 KB [M]. `mbw-app` itself at 3 would save up to 0.1 s more per 4K picture and make the program 10 % bigger [M]; not done. Static C runtime through `.cargo/config.toml`. Linker flags `/DEPENDENTLOADFLAG:0x800` (DLLs from System32 only) and `/CETCOMPAT`. Manifest: `asInvoker`, PerMonitorV2, UTF-8, long paths.

---

## 4. Files

```
Cargo.toml  .cargo/config.toml  .gitignore  LICENSE  THIRD-PARTY.md
assets/     app.ico                (the tray icon is drawn at run time)
README.md   for the user
docs/       DESIGN.md  research/{app,capture,fnkeys,hook,shell}.md  third-party.py (writes THIRD-PARTY.md, run it when Cargo.lock changed)
crates/mbw-core/        pure logic, #![forbid(unsafe_code)], no Windows types
  src/key.rs            Vk, KeyEvent, Mods, Chord
  src/cmd.rs            Cmd: what the engine asks other threads to do
  src/context.rs        Place, AppKind, name tables, the Env trait
  src/driver.rs         whose top row it is: the dropdown and the driver that was found
  src/rules.rs          the shortcut table, the Shortcuts page's texts
  src/optkeys.rs        Option characters and dead keys
  src/engine.rs         the state machine
  src/mouse.rs          which clicks and wheel turns get the Control key
  src/config.rs         settings file: schema, parsing
  src/proto.rs          pipe messages
  src/geom.rs           rectangles, area selection
  src/names.rs          screenshot file names
  tests/engine.rs       tables and property tests against a pretend Windows
crates/mbw-win/         Windows adapters used by more than one role
  src/pump.rs  gdi.rs  monitors.rs                       shared foundations
  src/hook.rs  inject.rs  focus.rs  shared.rs            keyboard
  src/apps.rs                                            windows and apps
  src/brightness.rs  devices.rs                          hardware
  src/battery.rs  consumer.rs  hid.rs                    battery level, brightness keys with Magic Utilities, what both need
  src/launch.rs  pipe.rs  store.rs  log.rs  task.rs      app shell
  tests/no_key_log.rs                                    files that see keys cannot log
  examples/probe.rs  live.rs  fnwatch.rs  battery.rs     timings; first live run; fn test; battery and brightness keys, only reads
crates/mbw-app/         the exe
  build.rs  app.manifest
  ui/{main,look,settings,forcequit,eject,power}.slint    look: colours and controls of all windows
  src/main.rs  guard.rs  install.rs  decode.rs
  src/pc.rs  pc/real.rs                                  eject, sleep, displays off, shut down. real: not compiled into tests
  src/engine/{mod,tray,osd,desk,switcher}.rs
  src/agent/{mod,appsettings}.rs
  src/agent/shot/{mod,capture,overlay,save,clip}.rs
  src/agent/ql/{mod,select,view,text,media,pages,info}.rs  testdata/preview.png
  src/ui/{mod,settings,forcequit,drives,eject,power}.rs  screen.rs   drives: what can be ejected; screen: a window in memory, for tests
```

---

## 5. Contracts between modules

These are the exact public signatures; the code compiles with them. Change one only by agreement with everyone who uses it (section 17). Private items are up to the owner. A script compared every public signature of the code with this section after the last merge [M].

### 5.1 `mbw-core`

**`key.rs`**
```rust
pub struct Vk(pub u8);                       // Windows virtual key. Debug prints `Vk(..)`, never the key
pub mod vk { /* constants */ }
impl Vk { pub const fn is_extended(self) -> bool }   // must be sent with KEYEVENTF_EXTENDEDKEY
/// One physical key event, exactly as the hook saw it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyEvent { pub vk: Vk, pub scan: u8, pub extended: bool, pub down: bool, pub time_ms: u32, /** When the hook got it, from `QueryPerformanceCounter`. Only differences mean anything. */ pub at_us: u64 }

/// The user's modifiers, in Mac terms.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, Serialize, Deserialize)]
pub struct Mods(pub u8);
impl Mods { pub const NONE, CMD, CTRL, OPT, SHIFT; pub const fn or(self, o: Mods) -> Mods; without(self, o: Mods) -> Mods; has(self, o: Mods) -> bool; is_empty(self) -> bool }
/// A shortcut such as `ctrl+option+cmd+esc`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord { pub mods: Mods, pub key: Vk }
impl Chord {
    /// May be the on/off shortcut: a key with a name, plus two of cmd, ctrl, option; or F13 to F24.
    pub fn is_safe(&self) -> bool
}                                            // Display, FromStr, Serialize, Deserialize use the text form
```
**`cmd.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    /// The on/off shortcut was pressed.
    Toggle,
    /// The settings window asked for a shortcut and this is it.
    Recorded(Chord),
    Switch(SwitchOp),
    /// cmd+backtick. The first press after Command went down takes a snapshot of the windows.
    Cycle { back: bool },
    /// Command was released after at least one `Cycle`.
    CycleEnd,
    QuitApp, CloseWindow, Minimize, HideApp,
    Lock, ForceQuit, AppSettings,
    /// The Eject key: the window that ejects drives, and with Control the one that asks about restart, sleep and shutdown.
    EjectDrives, PowerDialog,
    /// Come when nothing of their shortcut is held any more, or letting go of it would wake the PC at once.
    DisplaysOff, Sleep,
    /// In 64ths of the full range. 4 is one normal step, 1 is a fine step.
    Brightness(i8),
    Shot { area: bool, clipboard: bool },
    Overlay(OverlayKey),
    QuickLook(QuickLookOp),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SwitchOp { Open { back: bool }, /** `repeat`: the key is being held. */ Step { back: bool, repeat: bool }, Quit, Hide, Cancel, Commit }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum OverlayKey { SpaceDown, SpaceUp, Esc }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum QuickLookOp { Toggle, Close, SelectionMayHaveMoved }
```
**`context.rs`**
```rust
pub struct Name { .. }                       // class or file name, 64 bytes, no allocation
impl Name { pub const EMPTY: Name; pub fn from_utf16(s: &[u16]) -> Name; pub fn as_str(&self) -> &str }
/// What kind of control has the focus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    /// File list of an Explorer window.
    Items,
    Desktop,
    /// File list of an Open or Save dialog.
    DialogItems,
    /// Folder tree of an Explorer window or a file dialog.
    Tree,
    /// Any other list or tree. Select-and-delete would act on its items.
    List,
    /// A classic menu is open.
    Menu,
    /// A classic `Edit` control: dialogs, rename boxes. Ctrl+Backspace is not reliable there.
    ClassicEdit,
    /// Everything else. Treated as ordinary typing.
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppKind {
    /// Nothing known. cmd+W closes the window.
    Normal,
    /// Closes a tab or document with Ctrl+W.
    Tabs,
    /// A standard dialog, whichever program it belongs to.
    Dialog,
    /// Shows mostly lists in which Delete does damage: Task Manager, Registry Editor, Photos.
    Tool,
    /// Blender and games: Option and Control belong to the program.
    OwnKeys,
    WindowsTerminal, Console, Mintty, OtherTerminal,
    /// VS Code and relatives, Claude: an editor with a terminal inside that we cannot tell apart.
    CodeEditor, Claude,
    /// Visual Studio. As above, but other keys for tabs.
    VisualStudio,
    Excel, Mail, Firefox, Chromium, Explorer,
    /// Like `Mail`, but Ctrl+F forwards the message there.
    Outlook,
    /// Like `Normal`, but Ctrl+Y deletes a line there and Ctrl+Shift+Z is redo.
    JetBrains,
    /// Windows' own, new or classic. Like `Normal`, but Clear is Esc there.
    Calculator,
}
impl AppKind { pub fn is_terminal(self) -> bool }
pub fn classify_place(focus: &str, parent: &str, root: &str, menu_open: bool) -> Place;
/// `exe`: the program inside. A Store app's window belongs to Windows' own `ApplicationFrameHost.exe`.
pub fn classify_app(class: &str, exe: &str) -> AppKind;
/// Everything the engine may ask about the outside world. Called only for keys that need it.
pub trait Env {
    fn place(&mut self) -> Place;
    fn app(&mut self) -> AppKind;
    /// Any value that changes when the focused window changes.
    fn focus_id(&mut self) -> u64;
    /// What Windows believed about this key before the current event.
    fn sys_down(&self, vk: crate::key::Vk) -> bool;
    fn caps_lock(&self) -> bool;
    /// The screenshot overlay covers the screen.
    fn overlay_active(&self) -> bool;
    fn quick_look_open(&self) -> bool;
    /// The settings window is waiting for a shortcut.
    fn recording(&self) -> bool;
    /// The window under the pointer would not get a click from us, because it has higher rights.
    fn refuses_clicks(&mut self) -> bool;
    /// How far the pointer may move, to each side, before a click becomes a drag.
    fn drag_distance(&self) -> (i32, i32);
    /// The program in front is dragging something with Windows' drag and drop. True as well if we cannot find out.
    fn dragging(&mut self) -> bool;
    /// The title of the window in front is that of a table in Google Sheets. Asked only when Clear is pressed in a browser.
    fn sheet(&mut self) -> bool;
}
/// Browsers show "Budget - Google Sheets", then their own name or nothing. The title is only compared, never kept.
pub fn names_a_sheet(title: &[u16]) -> bool;
```
**`driver.rs`** (what it decides: 11.3)
```rust
/// The driver that handles the top row of the connected Apple keyboard, from `devices::look`. If there are several, the last one here counts.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
pub enum Driver { #[default] None, Other, KeyMagic2, MagicUtilities }
/// What to do with the Win+Tab and Ctrl+Alt+Tab that Magic Utilities makes of its keys (6.8).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriverChords { /** No such driver. */ Typed, /** Task View and the Start menu. */ Act, /** They reach Windows as the driver meant them. */ LeaveToWindows }
/// What the dropdown, the connected keyboard and the switch for standard function keys add up to. Two private fields: only `new` builds it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Integration {
    /// The driver the app works with: the one that was found, after the dropdown had its say.
    pub driver: Driver,
    pub row: Row,
    pub chords: DriverChords,
    /// Magic Utilities' log and brightness reports may be read: its driver is really there, and the dropdown is not on Off.
    pub may_read: bool,
    /// The dropdown says Magic Utilities, an Apple keyboard is connected, and the driver is not on it.
    pub missing: bool,
}
impl Integration {
    /// `found`: what `devices::look` saw, never the result of an earlier decision.
    pub fn new(c: &Config, apple_keyboard: bool, found: Driver) -> Integration;
    /// The Eject key can arrive, as Insert.
    pub fn hears_eject(&self) -> bool;
    /// Why the switch "Insert acts as Eject" does nothing, for the settings window.
    pub fn why_no_eject(&self) -> Option<&'static str>;
    /// The switch for standard function keys does something.
    pub fn switch_works(&self) -> bool;
    /// Why it does nothing, for the settings window.
    pub fn why_idle(&self) -> Option<&'static str>;
    /// The line below the dropdown.
    pub fn in_words(&self) -> &'static str;
}
pub const TITLE: &str;                       // of the dropdown
pub const CHOICES: [(DriverIntegration, &str); 3];
pub const MISSING: &str;                     // also the tray notification
```
**`rules.rs`**
```rust
/// Which of the bare F-keys are ours. `DriverOwned`: another driver already remaps the row, we only do F3 and F4. `Function`: none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row { Media, DriverOwned, Function }

/// Compact settings for the hook thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rules { pub toggle: Chord, pub row: Row, /** What the key chords of Magic Utilities do. */ pub chords: DriverChords, /** Insert is the Eject key. */ pub eject: bool, pub option_chars: OptionChars, pub text_nav: bool, /** cmd+click and cmd+scroll. */ pub mouse: bool, pub finder: bool, pub quick_look: bool, pub screenshots: bool }
impl Rules {
    /// `driver`: what `devices::look` found. The dropdown is applied here (`Integration`).
    pub fn new(c: &Config, apple_keyboard: bool, driver: Driver, agent: bool) -> Rules;
}
/// What Eject does. It arrives as Insert. None: nothing at all, and Insert does not reach the program either.
pub fn eject(mods: Mods) -> Option<Cmd>;
/// What Clear sends. It arrives as Num Lock.
pub fn clear(mods: Mods, env: &mut impl Env) -> Option<Combo>;
/// The event with the name of the digit, if Windows took a key of the number pad for a cursor key.
pub fn digit(ev: &KeyEvent) -> KeyEvent;
/// Where on the number pad a key sits that Windows calls by two names: a digit or a cursor key, Num Lock or (with Control) Pause.
pub fn pad_place(ev: &KeyEvent) -> Option<usize>;
pub const PAD_PLACES: usize = 0x53 - 0x45 + 1;
pub const HELP: &[(&str, &[(&str, &str)])];   // for the Shortcuts page
pub const LIMITS: &[&str];                   // shown below it: what a hook cannot do better
/// The table already uses this shortcut, so it cannot be the on/off switch. Always true with Tab: Magic Utilities' keys send it.
pub fn is_taken(c: Chord) -> bool;
```
**`mouse.rs`**
```rust
/// One physical event of the mouse, exactly as the hook saw it. `Button` is the main button, whichever side it is on. The other buttons stay plain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseEvent { Button { down: bool, x: i32, y: i32 }, Move { x: i32, y: i32 }, Wheel { delta: i16, horizontal: bool } }
```
**`engine.rs`**
```rust
pub enum Verdict { Pass, Swallow }
pub enum Stroke { Key { vk: Vk, down: bool }, /** Typed character. */ Unit(u16), /** The main mouse button, where the pointer is. */ Button { down: bool }, Wheel { delta: i16, horizontal: bool }, /** The Num Lock key, for Windows' own note about it. Our hook hides this event from everybody. */ NumLock { down: bool } }
pub const MAX_STROKES: usize = 48;
pub struct Out { .. }                        // Default. Fixed size
impl Out { pub fn strokes(&self) -> &[Stroke]; pub fn cmds(&self) -> impl Iterator<Item = Cmd> + '_ }
pub struct Engine { .. }
impl Engine {
    pub fn new(rules: Rules) -> Engine;
    pub fn set_rules(&mut self, rules: Rules);
    pub fn enabled(&self) -> bool;
    pub fn hiding(&self) -> bool;            // a hidden key is held: the hook must stay
    /// A hidden key has been silent for `after_ms`: we probably missed its release. `now_ms` is `GetTickCount`, like `KeyEvent::time_ms`.
    pub fn stale(&self, now_ms: u32, after_ms: u32) -> bool;
    pub fn command_held(&self) -> bool;
    /// The mouse hook must be there: Command is held, or a press that got the Control key waits for its release.
    pub fn wants_mouse(&self) -> bool;
    /// Such a press waits for its release.
    pub fn clicking(&self) -> bool;
    /// The release was missed, or the press could not be sent. The release passes unchanged then.
    pub fn forget_click(&mut self);
    pub fn mods(&self) -> Mods;
    pub fn set_enabled(&mut self, on: bool, out: &mut Out);
    /// After any time in which keys may have bypassed the hook. `win_is_real`: see 6.2.
    pub fn resync(&mut self, win_is_real: bool, env: &mut impl Env, out: &mut Out);
    pub fn on_key(&mut self, ev: KeyEvent, env: &mut impl Env, out: &mut Out) -> Verdict;
    /// If the result is `Swallow` and the strokes cannot be sent, call `forget_click` and let the event pass, or a click would be lost.
    pub fn on_mouse(&mut self, ev: MouseEvent, env: &mut impl Env, out: &mut Out) -> Verdict;
}
```
**`config.rs`**
```rust
pub const SCHEMA: u32 = 1;
pub const MAX_BYTES: usize = 64 * 1024;

pub enum TopRow { Media, Function }
pub enum OptionChars { Both, Left, Off }
pub enum DriverIntegration { /** Work with it while it is there. */ Auto, /** Always expect it. */ MagicUtilities, /** Ignore it. */ Off }
pub struct Config {
    pub schema: u32,
    pub top_row: TopRow,
    pub driver_integration: DriverIntegration,
    pub option_chars: OptionChars,
    pub text_navigation: bool,
    /// cmd+click and cmd+scroll act like Ctrl+click and Ctrl+scroll.
    pub command_mouse: bool,
    pub finder_keys: bool,
    pub quick_look: bool,
    pub screenshots: bool,
    /// Magic Utilities can send the Eject key as Insert. Then every Insert key does what Eject does.
    pub insert_is_eject: bool,
    pub toggle: Chord,
    /// The first-run page has been seen.
    pub welcomed: bool,
}
pub enum ConfigError { TooBig, Damaged { line: u32 }, NewerSchema(u32), UnsafeToggle }
impl Config {
    /// One bad value falls back to its default and costs nothing else. `Damaged` only if the file is not TOML at all.
    pub fn parse(s: &str) -> Result<Config, ConfigError>;
    /// For settings from the pipe and a recorded shortcut. What this accepts can be saved and read back.
    pub fn check(self) -> Result<Config, ConfigError>;
    pub fn to_toml(&self) -> String;
}
```
**`proto.rs`**
```rust
/// Version of this program as one number: 1.2.3 is 10203. Both ends of a pipe must be the same build.
pub const BUILD: u32;
pub const MAX_LINE: usize = 16 * 1024;

pub enum ToEngine {
    /// Must be the first message, within 2 s. Never change the shape of `Hello`, `Quit` and `WrongBuild`: a newer version uses them to replace an older one.
    Hello { build: u32, role: Role },
    // From the settings window.
    GetState, SetEnabled(bool), SetConfig(Config), RecordChord, CancelRecord, DisableStartAtLogin, Quit,
    // From the agent. Ignored unless the connection belongs to the agent process the engine started.
    // `true` is repeated every second while it is so: the engine forgets it after 3 s of silence.
    OverlayActive(bool), QuickLookOpen(bool),
    /// Something the user must hear about, shown as a tray notification.
    Problem(Problem),
    /// The level of the Apple keyboard's battery, every few minutes. None: not known. The engine also forgets it when this connection ends.
    Battery(Option<Battery>),
}
pub enum Role { Settings, Agent }

pub enum FromEngine {
    /// Answer to a `Hello` from another build. After it the engine accepts only `Quit` on this connection.
    WrongBuild { running: u32 },
    // To the settings window.
    State(State),
    /// None: cancelled or timed out.
    Recorded(Option<Chord>),
    Rejected(ConfigError),
    // To the agent.
    Shot { area: bool, clipboard: bool }, Overlay(OverlayKey), QuickLook(QuickLookOp), AppSettings,
    /// ctrl+shift+Eject and option+cmd+Eject, after all keys of the shortcut are up.
    DisplaysOff, Sleep,
    /// Switched off or locked: close the overlay and the preview.
    CloseAll,
    /// Read the battery level now. `log`: the log of Magic Utilities may be used (`Integration::may_read`). Until this comes it is not.
    Battery { log: bool },
}
pub struct State { pub enabled: bool, pub elevated: bool, pub config: Config, pub notes: Notes, pub battery: Option<Battery> }
/// Facts the settings window explains in words.
pub struct Notes {
    /// From `devices::look`.
    pub apple_keyboard: bool,
    /// Also from `devices::look`: what was found, whatever the dropdown says. The window asks `driver::Integration` what it means.
    pub driver: Driver,
    /// From `task::state`.
    pub start_at_login: bool,
    /// From `hook::register_toggle`.
    pub toggle_hotkey_taken: bool,
    /// From `store`. `not_saved`: the file belongs to a newer version, or the last save failed. Changes last until the app restarts.
    pub config_was_damaged: bool, pub not_saved: bool,
    /// From `launch::peek_runs`, asked when the settings window connects: PowerToys Peek would open its preview as well.
    pub peek_running: bool,
}
pub enum Problem { ScreenshotNotSaved, ClipboardBusy, CaptureFailed, /** In percent. */ KeyboardBatteryLow(u8) }
/// Shown only through the texts of `mbw_win::battery`, which say how old the value is.
pub struct Battery {
    pub percent: u8,
    /// None: not known.
    pub charging: Option<bool>,
    pub source: BatterySource,
    /// When the keyboard had this level, in seconds since 1970. For `Windows` the time we asked, because Windows does not say.
    pub at: u64,
}
pub enum BatterySource { Keyboard, Windows, /** From its log, so never the present level. */ MagicUtilities }
```
**`geom.rs, names.rs`**
```rust
pub struct Point { pub x: i32, pub y: i32 }
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }   // half open
impl Rect { pub fn width(&self) -> i32; pub fn height(&self) -> i32; pub fn contains(&self, p: Point) -> bool; pub fn intersect(&self, o: &Rect) -> Option<Rect> }
pub struct DragKeys { pub shift: bool, pub option: bool, pub space: bool }
pub struct Drag { .. }
impl Drag { pub fn new(bounds: Rect, at: Point) -> Drag; pub fn move_to(&mut self, p: Point, keys: DragKeys); pub fn rect(&self) -> Option<Rect> }

pub struct LocalTime { pub year: u16, pub month: u8, pub day: u8, pub hour: u8, pub minute: u8, pub second: u8 }
pub fn screenshot(t: LocalTime, clock_24h: bool, n: u32) -> String;
```

`optkeys.rs`, `rules::lookup` and its types `Hit`, `Act` and `Combo` are used only inside `mbw-core`.

### 5.2 `mbw-win`

**`lib.rs`**
```rust
pub struct Win(pub isize);                   // window handle that may cross threads
impl Win { pub fn h(self) -> HWND; pub fn is_none(self) -> bool }   // From<HWND>
pub fn wide(s: &str) -> Vec<u16>;
```
**`pump.rs`**
```rust
pub struct Mailbox<T> { .. }                 // Clone
impl<T: Send + 'static> Mailbox<T> { pub fn post(&self, t: T) -> bool }
pub trait Handler: 'static {
    type Msg: Send + 'static;
    fn on_msg(&mut self, m: Self::Msg);
    fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> { None }
}
pub const CLASS: &str;
pub fn window(ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, title: &str) -> windows::core::Result<Win>;
/// Runs this thread's message loop until `quit`.
pub fn run<H: Handler>(title: &str, make: impl FnOnce(Win, Mailbox<H::Msg>) -> H) -> windows::core::Result<i32>;
/// Ends this thread's `run`. Use this instead of `PostQuitMessage`. It does not get through to an open menu: close that first, with `EndMenu`.
pub fn quit(code: i32);
pub fn with<H: Handler, R>(f: impl FnOnce(&mut H) -> R) -> Option<R>;
// For our own windows, so that the files of the app need no `unsafe` (14.3).
/// Shows one of our windows at `r`, above all others. It does not get the focus.
pub fn show_on_top(w: Win, r: Rect);
pub fn hide(w: Win);
/// For a window of the calling thread. One that is gone already is ignored.
pub fn destroy(w: Win);
/// `on_window` gets WM_TIMER with `id` as `wp` every `ms` until `stop_timer`. The same id again starts the time over.
pub fn start_timer(w: Win, id: usize, ms: u32);
pub fn stop_timer(w: Win, id: usize);
```
**`focus.rs`**
```rust
/// A flag that goes out by itself, so a lost message or a dead helper can never keep keys swallowed.
pub struct Until(AtomicU64);
impl Until { pub const fn never() -> Until; pub fn set(&self, ms: u64); pub fn clear(&self); pub fn is_on(&self) -> bool }
/// What the keyboard is lent to. `overlay` is set by the hook thread for 2 s when it asks for an area screenshot, then for 3 s at a time by the agent's reports.
/// `recording` counts only while a window of process `recorder` is in front.
pub struct Modes { pub overlay: Until, pub quick_look: Until, pub recording: Until, pub recorder: AtomicU32 }
pub static MODES: Modes;
pub struct Probe { .. }                      // Default. Lives on the hook thread, implements Env
impl Probe { pub fn new_event(&mut self); pub fn foreground(&self) -> Win }
```
**`inject.rs`**
```rust
//! Sending keys, and clicks and wheel turns with a Control key.
/// Marks our own events. The hook lets any event with exactly this `dwExtraInfo` through before doing anything else.
pub const TAG: usize = 0x4D42_5701;
/// Marks our own events that the hook hides from everybody. They exist only for what Windows notes before it asks a hook: the state of Num Lock.
pub const HIDDEN: usize = 0x4D42_5702;
/// A typed character becomes two events.
pub const MAX_INPUTS: usize = 2 * MAX_STROKES;
/// Pure, so it can be tested without sending anything. `scan` maps a key to its scan code (a table built once with `MapVirtualKeyExW`).
/// The extended flag comes from `Vk::is_extended`, never from that table: it lacks the flag for arrows, Home, End, Insert and Delete.
/// `swapped`: the right mouse button is the main one.
pub fn inputs(strokes: &[Stroke], scan: impl Fn(Vk) -> u8, swapped: bool, buf: &mut [INPUT; MAX_INPUTS]) -> usize;
/// `inputs`, then one `SendInput` call, so nothing can come in between. False: Windows refused (another program runs with higher rights).
pub fn send(strokes: &[Stroke]) -> bool;
/// After a crash, from the guard: release every modifier Windows believes is down. A masking key goes before Alt and Win.
pub fn release_modifiers();
/// An empty mouse event. It moves nothing, but makes Windows accept our next `SetForegroundWindow`.
pub fn nudge();
```
**`hook.rs`**
```rust
//! The keyboard hook, the mouse hook that is there only while Command is held, and their thread. The callbacks allocate nothing, take no lock, write no log
//! and call into no other window.
#[derive(Clone, Copy, Debug)]
pub enum HookMsg {
    /// Off takes effect at once: every new key passes. The hook itself is removed as soon as no hidden key is held (`Engine::hiding`).
    /// `by_hotkey`: Windows' own hotkey fired, so the shortcut is still held down (`resync(true, ..)`).
    Enable { on: bool, by_hotkey: bool },
    /// Works from the next key on, also while keys are held: what is down keeps the treatment it got.
    /// `watch`: Windows' hotkey for the shortcut is not ours, so the hook stays while off and only looks for the shortcut.
    Rules { rules: Rules, watch: bool },
    /// Keys may have bypassed us: reinstall the hook, then `resync(false, ..)`. Main sends it for unlock, resume, session changes and a removed keyboard.
    /// Desktop switches, administrator windows and silent removal are noticed by the hook thread itself (DESIGN 9.2).
    Blind,
    Quit,
}
/// Dropping it waits up to 1 s; afterwards the hook is gone and nothing of ours is still being sent.
pub struct Hook { _p: () }
impl Hook {
    /// `sink` runs inside the callback: it may only post to mailboxes.
    /// `Cmd::Toggle` is special: the hook thread switches itself first, stores the result in `shared.enabled`, and only then tells the sink.
    /// So the shortcut works even when every other thread is stuck.
    pub fn start(rules: Rules, watch: bool, shared: &'static Shared, sink: impl Fn(Cmd) + Send + 'static) -> windows::core::Result<Hook>;
    /// False: the hook thread is gone.
    pub fn send(&self, m: HookMsg) -> bool;
}
/// `RegisterHotKey` on the calling thread, id 1. Stays registered while on as well: Windows can only fire it when our hook is dead.
pub fn register_toggle(w: Win, chord: Chord) -> bool;
pub fn unregister_toggle(w: Win);
/// Only for `examples/live.rs`: counts whether `GetAsyncKeyState` in the callback says what the engine relies on (section 18). It knows no key.
#[doc(hidden)] pub static STATE_CHECK: StateCheck;
```
**`shared.rs`**
```rust
//! Memory shared by the guard and the engine it started. Survives an engine crash.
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
/// Guard side, with `enabled` = 1. The handle is inheritable; pass its number on the engine's command line.
pub fn create() -> windows::core::Result<(isize, &'static Shared)>;
/// Engine side. None if the handle is not a section of the right size.
pub fn open(handle: isize) -> Option<&'static Shared>;
pub fn now_ms() -> u64;
/// Engine exit codes. Anything else counts as a crash.
pub mod exit { pub const QUIT: i32 = 0; pub const RESTART: i32 = 10; pub const STARTED_ELSEWHERE: i32 = 11; pub const PANIC: i32 = 12; }
```
**`apps.rs`**
```rust
//! Which windows belong to which app, and bringing them forward.
/// Window AppUserModelID, else process AppUserModelID, else the program's path in lower case.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct AppKey(pub String);
#[derive(Clone, Debug)]
pub struct App {
    pub key: AppKey,
    pub name: String,
    pub exe: std::path::PathBuf,
    /// The process that owns the app. For Store apps the one behind the frame, never the frame's.
    /// 0 if it cannot be found, which happens for a minimised Store app. Never act on process 0.
    pub pid: u32,
    /// Front to back. Includes minimised windows, never "Ghost" windows.
    pub windows: Vec<Win>,
    pub hung: bool,
    /// `launch::is_higher`.
    pub higher: bool,
}
/// Every app with a window that Alt+Tab would show, front to back. About 1 ms; never call it on the hook thread.
pub fn list() -> Vec<App>;
pub fn key_of(w: Win) -> Option<AppKey>;
/// None if nothing real is in front: desktop, taskbar, Start, Search, a hidden or minimised window, or one of our `pump::CLASS` windows.
/// Settings and Force Quit are ordinary windows here.
pub fn front() -> Option<Win>;
/// The window that a dialog or palette belongs to; otherwise `w` itself.
pub fn main_window(w: Win) -> Win;
/// Restores, picks the dialog in front of a disabled window, and tries `SetForegroundWindow`, then `inject::nudge` and again.
pub fn activate(w: Win) -> bool;
/// The shell and system hosts. Never closed, hidden or ended.
pub fn is_protected(app: &App) -> bool;
/// 32-bit premultiplied pixels, `px` square. Slow the first time; call from a worker.
pub fn icon(app: &App, px: i32) -> Option<crate::gdi::Image>;
```
**`gdi.rs`**
```rust
//! Small drawing kit on plain GDI: no graphics driver in our processes. Sizes in physical pixels.
/// Premultiplied BGRA, top row first.
#[derive(Clone, Debug, Default)]
pub struct Image { pub w: u32, pub h: u32, pub bgra: Vec<u8> }
/// 0xAARRGGBB, **not** premultiplied: 0xFF000000 is opaque black, 0x00FFFFFF is nothing at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u32);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align { Left, Centre, Right }
pub struct Font { _p: () }
impl Font { pub fn new(family: &str, px: i32, weight: i32) -> Font; }
/// A 32-bit picture in memory that GDI can draw on. New ones are transparent. May move to another thread.
/// Everything that draws mixes a colour that is not opaque with what is already there. To clear, use `pixels_mut().fill(0)`.
/// It keeps the stencil of its last text, so draw on the old one again instead of making a new one: much text is then much faster.
pub struct Surface { _p: () }
impl Surface {
    pub fn new(w: i32, h: i32) -> Option<Surface>;
    pub fn size(&self) -> (i32, i32);
    pub fn pixels(&self) -> &[u8];
    pub fn pixels_mut(&mut self) -> &mut [u8];
    pub fn fill(&mut self, r: Rect, c: Color);
    /// Smooth corners.
    pub fn round_rect(&mut self, r: Rect, radius: i32, c: Color);
    /// Paints only the four corners that `round_rect` leaves out: gives round corners to what is there already.
    pub fn round_off(&mut self, r: Rect, radius: i32, c: Color);
    pub fn image(&mut self, img: &Image, to: Rect);
    /// Like `image`, but with the nearest pixel instead of a mixture. For while the user drags an edge: `image` is too slow for that on a big monitor.
    pub fn image_rough(&mut self, img: &Image, to: Rect);
    /// One line, cut with an ellipsis. Returns the width used.
    pub fn text(&mut self, r: Rect, s: &str, f: &Font, c: Color, a: Align) -> i32;
    /// Copies `from` to the window's client position `to`. Call from WM_PAINT or right after a change. In WM_PAINT return None afterwards, or Windows asks for ever.
    pub fn present(&self, w: Win, from: Rect, to: Point);
    /// For a `WS_EX_LAYERED` window: makes this surface, with its transparency, the window's whole content, size and position.
    pub fn present_layered(&self, w: Win, at: Point) -> bool;
    /// Copies a piece of the screen into this surface at 0,0. The result is opaque.
    pub fn grab_screen(&mut self, r: Rect) -> bool;
}
/// Windows 11 rounded corners, dark or light border, never activated by a click.
pub fn style_panel(w: Win, dark: bool);
/// The window is missing from every screenshot and recording, also from our own.
pub fn keep_out_of_screenshots(w: Win);
pub fn apps_use_dark() -> bool;
pub fn taskbar_is_dark() -> bool;
```
**`monitors.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Monitor { pub handle: isize, pub rect: Rect, pub work: Rect, pub dpi: u32, pub primary: bool }
/// Always asks Windows. Never keep the result across user actions.
pub fn all() -> Vec<Monitor>;
pub fn under_pointer() -> Monitor;
pub fn of_window(w: Win) -> Monitor;
```
**`pipe.rs`**
```rust
//! JSON lines over a named pipe that only this user, administrators and the system can open.
pub type ConnId = u32;
#[derive(Debug)]
pub struct PipeEvent<M> { pub id: ConnId, pub what: What<M>, pub ack: Ack }
#[derive(Debug)]
pub enum What<M> { Open { pid: u32 }, Msg(M), Closed }
/// Drop it when the event has been handled. Only then does this connection read its next line, or its place become free for a new one.
/// So a client that floods us has at most one event in our mailbox and slows down only itself.
#[derive(Debug)]
pub struct Ack(/* private */);
pub struct Server { _p: () }
impl Server {
    /// `on` runs on pipe threads. A connection is closed when a line is too long or does not parse, when its first line takes longer than 2 s,
    /// and when 64 unread answers have piled up. At most 8 connections; more are refused.
    pub fn start<M: DeserializeOwned + Send + 'static>(user_sid: &str, on: impl Fn(PipeEvent<M>) + Send + Sync + 'static) -> windows::core::Result<Server>;
    /// Queues and returns. False: the connection is gone.
    pub fn send<T: Serialize>(&self, id: ConnId, m: &T) -> bool;
    /// After everything queued has been written, 1 s at most. `Closed` follows.
    pub fn close(&self, id: ConnId);
}
pub struct Client { _p: () }
impl Client {
    /// `on(None)` once when the engine goes away.
    pub fn connect<M: DeserializeOwned + Send + 'static>(on: impl Fn(Option<M>) + Send + 'static) -> windows::core::Result<Client>;
    pub fn send<T: Serialize>(&self, m: &T) -> bool;
}
```
**`launch.rs`**
```rust
//! The user behind the desktop, and starting our own helpers with that user's normal rights.
/// Taken from Explorer's process, so it is right even when the engine runs under another account.
/// `roaming` and `local` are the user's AppData folders; our own folder in each is called `MacButWindows`.
pub struct DesktopUser { pub sid: String, pub roaming: PathBuf, pub local: PathBuf, _token: isize }
impl DesktopUser {
    /// None while Explorer is not running yet, and while Explorer itself runs as administrator, because then it has no normal rights to lend us.
    /// Retry; never fall back to our own token.
    pub fn find() -> Option<DesktopUser>;
    /// Runs `f` on this thread with the user's normal rights. All file writes of the engine go through here.
    pub fn as_user<R>(&self, f: impl FnOnce() -> R) -> windows::core::Result<R>;
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Helper { Agent, Settings, ForceQuit, Eject, Power }
pub struct Child { pub pid: u32, _handle: isize }
impl Child { pub fn is_alive(&self) -> bool; pub fn kill(&self); }
/// Starts our own program, nothing else, as a child of Explorer, and allows it to come to the front.
/// The closed enum is the point: there is no way to pass a command.
pub fn start_helper(user: &DesktopUser, h: Helper) -> windows::core::Result<Child>;
pub fn is_elevated() -> bool;
/// From `QueryFullProcessImageNameW`, which follows a rename of the running file. `GetModuleFileNameW` keeps the old path.
pub fn own_exe() -> PathBuf;
/// The path of our own program and the file itself. While it is open nobody can rename, delete, replace or change it.
/// An error if something else has taken the place of the running program.
pub fn hold_own_exe() -> std::io::Result<(PathBuf, File)>;
/// One of Windows' own folders (`FOLDERID_..`) for the user this process runs as. The engine's own user folders are in `DesktopUser`.
pub fn known_folder(id: &GUID) -> Option<PathBuf>;
/// The process has higher rights than we do. True as well if we cannot find out.
pub fn is_higher(pid: u32) -> bool;
/// PowerToys Peek is running.
pub fn peek_runs() -> bool;
/// Lets only one process at a time do something: be the guard, show the settings window. Whoever holds it lets go by dropping it or by ending.
pub struct Claim(/* private */);
impl Claim { /** None: another process has it. */ pub fn take(name: PCWSTR) -> Option<Claim> }
/// Held by the guard for as long as it runs.
pub const GUARD_MUTEX: PCWSTR;
/// A copy of the app is running in this session.
pub fn guard_runs() -> bool;
/// The only two things that are ever started as administrator, both roles of our own program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AsAdmin { Install, Uninstall }
/// Shows Windows' administrator prompt and waits for the end, 10 minutes at most: call it from a worker, never from a window thread.
/// Gives the exit code. None: refused, not finished, or somebody is being asked already.
pub fn run_as_admin(what: AsAdmin) -> Option<i32>;
/// A plain message box in front of the other windows. Waits until the user has closed it.
pub fn message(text: &str);
/// Call first in every role: DLLs from System32 only, no error boxes, no memory in crash reports.
/// `trusted`: guard, engine and installer. They also refuse folder links made by normal users. Never in a helper: there it would break the user's own
/// links, and every program the helper starts would inherit it.
pub fn harden_process(trusted: bool);
```
**`store.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Loaded { Fresh, Ok, /** Kept as config.bad.toml, defaults used. */ Damaged(ConfigError), /** Written by a newer version, or could not be read. Defaults used, file left alone. Never call `save` afterwards. */ Newer }
/// Call inside `DesktopUser::as_user`. `dir` is our own folder: `roaming` plus `MacButWindows`.
pub fn load(dir: &Path) -> (Config, Loaded);
/// Temporary file, flush, rename. Call inside `DesktopUser::as_user`, never on the hook or a window thread.
pub fn save(dir: &Path, c: &Config) -> std::io::Result<()>;
```
**`log.rs`**
```rust
//! A log line is a fixed text from our source code plus one number: no titles, no paths. The number could be a key code,
//! so the files that see keys may not log at all (`tests/no_key_log.rs`).
/// Never blocks. Lines from before `start` are kept (up to 200).
pub fn note(event: &'static str, n: i64);
/// `role` picks the file name: engine.log, agent.log, ui.log, guard.log, install.log. 1 MB, two old files.
pub fn start(role: &'static str, user: crate::launch::DesktopUser);
/// Waits until the lines noted so far are in the file, half a second at most. `main.rs` calls it when a role returns;
/// a role that ends its process itself, or shows a message box first, calls it before that.
pub fn flush();
```
**`task.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskState { Missing, Ready, /** Points to another program or was changed. */ Foreign }
/// COM is started for the time of the call if the thread has none. `register` and `remove` need administrator rights.
pub fn register(exe: &Path, user_sid: &str) -> windows::core::Result<()>;
pub fn remove() -> windows::core::Result<()>;
pub fn state(exe: &Path) -> TaskState;
pub fn run_now() -> windows::core::Result<()>;
/// Registers nothing: asks Windows whether the XML is valid. Used by a test.
pub fn validate(exe: &Path, user_sid: &str) -> windows::core::Result<()>;
// The rest of an installation, for `install.rs`.
/// `Program Files\MacButWindows`. It need not exist yet.
pub fn install_folder() -> Option<PathBuf>;
/// A real folder, no link, that belongs to Administrators, the system or TrustedInstaller.
pub fn is_safe_folder(dir: &Path) -> bool;
/// Our entry in the Start menu of all users, where only administrators can write.
pub fn start_menu_entry() -> Option<PathBuf>;
pub fn add_shortcut(link: &Path, exe: &Path) -> windows::core::Result<()>;
/// Windows' list of installed apps.
pub fn add_to_app_list(exe: &Path) -> windows::core::Result<()>;
pub fn remove_from_app_list() -> windows::core::Result<()>;
pub fn delete_at_restart(path: &Path) -> windows::core::Result<()>;
```
**`devices.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Keyboards {
    /// An Apple keyboard is connected by USB or Bluetooth, or we could not find out.
    pub apple: bool,
    /// The driver on it that changes the top row. What that means for the app depends on the settings: `driver::Integration` decides.
    pub driver: Driver,
}
/// Took 0.4 ms here [M]. Main thread. When it is asked: 11.3.
pub fn look() -> Keyboards;
```
**`brightness.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrightMsg { /** 64ths of the range. */ Step(i8), /** Monitors changed, or the PC woke up. */ Forget }
/// `level` is None when this monitor does not take brightness commands.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shown { pub monitor: Rect, pub dpi: u32, pub level: Option<f32> }
/// Starts the only thread that talks to monitors. `show` is called before the slow write.
pub fn start(show: impl Fn(Shown) + Send + 'static) -> SyncSender<BrightMsg>;
/// Pure step arithmetic: current value and maximum to new value and shown level.
pub fn step(cur: u32, max: u32, delta: i32) -> (u32, f32);
/// A notebook's own display is on. Took 0.2 ms here [M].
pub fn built_in_display() -> bool;
```
**`consumer.rs`**
```rust
//! The brightness keys while Magic Utilities' driver handles the top row (11.2).
/// Dropping it ends the thread and waits for that, 1 s at most.
pub struct Consumer { .. }
impl Consumer {
    /// `step` gets 64ths of the range like `Cmd::Brightness`, on this thread. It must not wait. Nothing is read until `set(true)`.
    pub fn start(step: impl Fn(i8) + Send + 'static) -> windows::core::Result<Consumer>;
    /// Never blocks. False ends a held key at once.
    pub fn set(&self, active: bool);
}
/// Only for `examples/battery.rs`: what the connected keyboards declare.
pub fn declared() -> Vec<String>;
```
**`battery.rs`**
```rust
//! How full the Apple keyboard's battery is. Runs in the agent, with normal rights, never in the engine (11.12).
/// Dropping it ends the thread.
pub struct Gauge { .. }
/// `remember`: keep in a file that the user has been warned. `tell` gets `ToEngine::Battery` and `KeyboardBatteryLow`, on this thread.
pub fn start(remember: bool, tell: impl Fn(ToEngine) + Send + 'static) -> Gauge;
impl Gauge { /** Read now. `log`: Magic Utilities' log may be used. */ pub fn look(&self, log: bool) }
/// Can take some seconds: never on a window thread.
pub fn read(log: bool) -> Option<Battery>;
/// Only for `examples/battery.rs`.
pub fn sources() -> Vec<String>;
pub struct Clock { /** Seconds since 1970. */ pub now: u64, pub h24: bool, pub local: fn(u64) -> LocalTime }
impl Clock { pub fn now() -> Clock }
// The texts. They say how old the value is, and None or "Not known at the moment" once it is too old.
pub fn tooltip(on: bool, b: Option<Battery>, c: &Clock) -> String;
pub fn menu_line(b: Option<Battery>, c: &Clock) -> Option<String>;
pub fn settings_row(b: Option<Battery>, c: &Clock) -> String;
pub fn low_text(percent: u8) -> String;
```
`hid.rs` is private to `mbw-win`: the collections of the Apple keyboard, requests with a time limit, and Windows' notices about devices.

### 5.3 `mbw-app`

**`guard.rs`**
```rust
//! Starts the engine, restarts it after a crash or a hang, and leaves a plain Windows keyboard when that does not help.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start { ByUser, AtLogin }
pub fn run(how: Start) -> i32;
/// Pure restart policy. `crashes` holds the times (ms) of earlier abnormal exits, oldest first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next { Exit, Restart, GiveUp }
pub fn next(exit_code: i32, crashes: &[u64], now_ms: u64) -> Next;
```
**`decode.rs`**
```rust
//! Turns pictures, SVG and PDF pages into pixels in a separate low-rights process, so a broken file can only break that process.
/// `Locked`: it needs a password, or another program does not let us read it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError { Unsupported, Damaged, Locked, TimedOut, /** Windows did not let us start the decoder. */ NotStarted }
#[derive(Debug)]
pub struct Decoded { pub image: Image, /** Size of the original in pixels. */ pub full: (u32, u32), /** An SVG. */ pub drawing: bool }
/// What we can draw, judged by the first bytes and the name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format { Picture, Pdf }
pub fn format(file: &Path) -> Option<Format>;
/// Pictures and SVG, in the size that `picture_size` gives. A PDF is `Unsupported` here.
/// Blocks for up to 10 s; call from a worker. `cancelled` is asked every 20 ms; the child is ended when it says true, and the answer is `TimedOut`.
pub fn decode(file: &Path, room: Room, cancelled: &dyn Fn() -> bool) -> Result<Decoded, DecodeError>;
/// One PDF, open in one decoder process until this is dropped. The file itself is closed again, so the user can rename or delete it.
/// `open` and `page` block for up to 10 s; see `decode`.
pub struct Reader { _p: () }
impl Reader {
    pub fn open(file: &Path, cancelled: &dyn Fn() -> bool) -> Result<Reader, DecodeError>;
    /// Of every page, in 96ths of an inch. There is at least one, and at most 10,000.
    pub fn sizes(&self) -> &[(f32, f32)];
    /// `page` counts from 0. It is drawn in exactly this size, within `MOST_BYTES` and `MOST_SIDE`.
    pub fn page(&mut self, page: u32, w: u32, h: u32, cancelled: &dyn Fn() -> bool) -> Result<Image, DecodeError>;
}
/// The child's `main`. Arguments: file, section, kind, and for a PDF the two events (`<ask>,<done>`), else 0. Everything else is in the header of the section.
pub fn child(args: [&str; 4]) -> i32;
```
**`install.rs`**
```rust
/// Both change the PC and exit with 0 on success. Without administrator rights they start themselves again with "runas" (one UAC prompt) and wait.
pub fn install() -> i32;
pub fn uninstall() -> i32;
/// From the settings window: runs `--install` of this very program. Also used to replace a running older version. False: refused or failed, nothing changed.
/// Waits for the user and the installer, so call it from a worker thread.
pub fn ask_to_install() -> bool;
```
**`engine/mod.rs`**
```rust
//! The resident process: hook, tray, window commands, settings. Never starts a program except through `launch::start_helper`.
/// Everything the main thread reacts to, besides window messages.
#[derive(Debug)]
pub enum MainMsg {
    /// From the hook: on/off shortcut, shortcut for the settings window, lock, helper windows.
    Toggle, Recorded(Chord), Lock, ForceQuit, /** The list of drives. */ Eject, /** Restart, sleep, shut down. */ Power,
    /// For the agent.
    ToAgent(mbw_core::proto::FromEngine),
    Pipe(PipeEvent<ToEngine>),
    Brightness(Shown),
    // Answers of our own threads.
    Loaded(Config, Loaded), Saved(bool),
    /// `n`: the newest question this answers.
    Facts { n: u32, start_at_login: bool, peek_running: bool },
    /// Without the guard nobody would clean up after a crash, so we leave as well.
    GuardGone,
}
pub fn run(shared_handle: &str) -> i32;
```
**`engine/tray.rs`**
```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayEvent { /** Left click or Enter. */ Toggle, Menu { x: i32, y: i32 } }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuChoice { Toggle, FunctionKeys, Settings, Quit }
/// The icon is drawn at run time (command glyph; crossed out when off), so there are no icon files per theme and size.
pub struct Tray { _p: () }
impl Tray {
    /// Adds the icon, or keeps trying every 2 s for a minute if the taskbar is not there yet.
    pub fn new(w: Win, on: bool) -> Tray;
    pub fn set(&mut self, on: bool);
    /// For the tooltip, which is renewed once a minute, because its text ages.
    pub fn battery(&mut self, b: Option<Battery>);
    pub fn notify(&self, text: &str);
    /// Give it every message of the main window. Handles TaskbarCreated, theme and DPI changes itself.
    pub fn on_window(&mut self, msg: u32, wp: usize, lp: isize) -> Option<TrayEvent>;
}
/// Blocks in Windows' menu loop. Call it without holding a borrow of the main handler (see `pump::with`).
/// `function_keys`: None while the switch does nothing (`Integration::switch_works`), then the entry is grey. `level`: a grey first line.
pub fn menu(w: Win, x: i32, y: i32, on: bool, function_keys: Option<bool>, level: Option<&str>) -> Option<MenuChoice>;
```
**`engine/desk.rs`**
```rust
//! Quit, close, minimise, hide, window cycling and the app switcher. Own thread with a message loop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeskMsg { Switch(SwitchOp), Cycle { back: bool }, CycleEnd, Quit, Close, Minimize, Hide, /** Session locked, app switched off: close the switcher. */ Reset }
pub fn start() -> windows::core::Result<Mailbox<DeskMsg>>;
```
**`engine/switcher.rs`**
```rust
//! The row of app icons shown by cmd+Tab. Drawing and selection only; `desk` decides what happens with the choice.
pub struct Switcher { _p: () }
impl Switcher {
    /// Creates the hidden window on the calling thread. `timer_id` belongs to this module.
    pub fn new() -> windows::core::Result<Switcher>;
    /// `apps` in most-recently-used order. Shows itself 120 ms later, so a quick tap draws nothing.
    pub fn open(&mut self, apps: Vec<App>, back: bool);
    pub fn is_open(&self) -> bool;
    /// Moves the selection. Wraps, except when `repeat` (the key is being held) at the end of the row.
    pub fn step(&mut self, back: bool, repeat: bool);
    pub fn selected(&self) -> Option<&App>;
    /// The app list changed while open. Keeps the selection on the same app if it is still there.
    pub fn update(&mut self, apps: Vec<App>);
    pub fn close(&mut self);
    /// Some(true): an icon was clicked and is now selected; the caller commits.
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<bool>;
}
```
**`engine/osd.rs`**
```rust
/// The brightness indicator. Click-through, never focused, left out of screenshots, hides after 1.2 s.
pub struct Osd { _p: () }
impl Osd {
    pub fn new() -> windows::core::Result<Osd>;
    pub fn show(&mut self, s: Shown);
    /// True: the message was ours.
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> bool;
}
```
**`ui/mod.rs`**
```rust
/// Each returns when its window is closed. A second one brings the first to the front and exits.
pub fn settings() -> i32;
pub fn force_quit() -> i32;
pub fn eject() -> i32;
pub fn power() -> i32;
```
**`pc.rs`** (11.13)
```rust
//! What interrupts the work of the whole PC, and ejecting. Everything goes through one trait, so that tests have a pretend PC.
//! The real calls are in `pc/real.rs`. That file is not part of a test program, so no test can reach them.
pub trait Pc: Send + Sync {
    /// A key is held, as far as Windows knows. It does not know the keys that our own hook hides: Command and Eject.
    fn keys_held(&self) -> bool;
    /// False if Windows refused; so with `sleep`.
    fn displays_off(&self) -> bool;
    /// Returns when the PC has woken up again.
    fn sleep(&self) -> bool;
    /// Never forced: programs can ask about unsaved work, and the user can still cancel there. `Ok` means that Windows has begun.
    fn end(&self, how: End) -> Result<(), Stays>;
    /// `Ok` means that the drive can be unplugged, or the disc or card taken out.
    fn eject(&self, what: &Target) -> Result<(), Veto>;
}
pub enum End { Restart, ShutDown }
/// Why the PC stays on.
pub enum Stays { OthersSignedIn, EndsAlready, Refused }
pub enum Target { /** A whole device, by its name in Windows' device tree. */ Device(String), /** The discs or cards in these drives, all together. The drives themselves stay. */ Medium(Vec<Unit>) }
/// One drive for a disc or a card.
pub struct Unit { /** Its name in Windows' device tree. */ pub id: String, pub volumes: Vec<String> }
/// Why a drive was not ejected.
pub enum Veto { Program(String), Service(String), InUse, Rights, /** Of several drives in one device, some were ejected and some not. */ Partly, Other }
/// Panics in a test program: a test must bring its own PC.
pub fn this_pc() -> &'static dyn Pc;
// For the agent. Both return at once and wait on a thread of their own. `hidden`: a key of the shortcut that Windows cannot see is still held.
pub fn displays_off(hidden: impl Fn() -> bool + Send + 'static);
pub fn sleep(hidden: impl Fn() -> bool + Send + 'static);
/// The same for a caller that waits. False if Windows refused.
pub fn sleep_now(pc: &dyn Pc) -> bool;
```
**`agent/mod.rs`**
```rust
//! The unelevated helper: screenshots, Quick Look, opening settings of other apps, displays off and sleep.
/// Handed to the features so they can talk back to the engine.
#[derive(Clone)]
pub struct ToEngineLink { _p: () }
impl ToEngineLink { pub fn send(&self, m: ToEngine); }
pub enum AgentMsg { Engine(FromEngine), EngineGone, Shot(shot::ShotMsg), Ql(ql::QlMsg), /** For the engine, from the thread that reads the battery. */ Battery(ToEngine) }
pub fn run() -> i32;
```
**`agent/appsettings.rs`**
```rust
/// cmd+comma for Explorer and Firefox. Chromium browsers open no chrome:// address that another program gives them. Looks at the window in front itself; does nothing for other apps.
pub fn open_for_front_app();
```
**`agent/shot/mod.rs`**
```rust
//! Screenshots: freeze the screen, let the user choose, then save or copy.
pub enum ShotMsg { /** A worker finished encoding, saving or copying. */ Done(Result<(), mbw_core::proto::Problem>) }
pub struct Shot { _p: () }
impl Shot {
    pub fn new(link: ToEngineLink, mail: Mailbox<AgentMsg>) -> Shot;
    /// For an area it returns with the overlay open: `key` calls that were waiting in the pipe then find it.
    pub fn take(&mut self, area: bool, clipboard: bool);
    pub fn key(&mut self, k: OverlayKey);
    pub fn on_msg(&mut self, m: ShotMsg);
    /// Closes the overlay without a picture: engine gone, monitors changed, session locked.
    pub fn cancel(&mut self);
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize>;
}
/// What the user chose. `opaque` false: window corners are transparent.
pub struct Picture { pub image: Image, pub opaque: bool }
```
**`agent/shot/capture.rs`**
```rust
pub struct Frozen { pub monitor: Monitor, pub screen: Surface }
/// All monitors, the one under the pointer first. Empty if Windows refused one of them.
pub fn freeze() -> Vec<Frozen>;
pub fn freeze_one(monitor: Monitor) -> Option<Frozen>;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target { pub window: Win, pub frame: Rect }
/// Windows that can be picked, front to back. Take it together with `freeze`.
pub fn targets() -> Vec<Target>;
pub fn hit(targets: &[Target], p: Point) -> Option<Target> { targets.iter().find(|t| t.frame.contains(p)).copied() }
/// The window's own picture through Windows.Graphics.Capture. None: use `crop`.
pub fn window(t: Target) -> Option<Picture>;
/// Brings a picture from the graphics card into ordinary memory. The decoder uses it for PDF pages.
pub fn read(device: &ID3D11Device, context: &ID3D11DeviceContext, from: &ID3D11Texture2D) -> windows::core::Result<Picture>;
pub fn crop(f: &Frozen, r: Rect) -> Picture;
```
**`agent/shot/overlay.rs`**
```rust
//! One topmost, never-activated window per monitor, showing the frozen screen dimmed.
#[derive(Clone, Copy, Debug)]
pub enum Choice { Area { monitor: usize, rect: Rect }, Window(Target), Cancelled }
pub struct Overlay { pub frozen: Vec<Frozen> }
impl Overlay {
    pub fn open(frozen: Vec<Frozen>, targets: Vec<Target>) -> windows::core::Result<Overlay>;
    /// One of its windows, for timers that must not outlive it.
    pub fn window(&self) -> Win;
    pub fn key(&mut self, k: OverlayKey) -> Option<Choice>;
    /// Some: the overlay has already hidden itself.
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> (Option<isize>, Option<Choice>);
}
```
**`agent/shot/save.rs`**
```rust
pub fn encode_png(p: &Picture) -> Vec<u8>;
/// Into the user's Screenshots folder, never over an existing file.
pub fn save(png: &[u8]) -> std::io::Result<PathBuf>;
```
**`agent/shot/clip.rs`**
```rust
/// Puts "PNG" and CF_DIBV5 on the clipboard. Tries for 1 s if another program holds it.
pub fn copy(owner: Win, png: &[u8], p: &Picture) -> windows::core::Result<()>;
```
**`agent/ql/mod.rs`**
```rust
//! Quick Look.
/// Answers from workers carry the number of the request, so late ones are ignored.
pub enum QlMsg { Selection(Option<Item>), Found { request: u32, found: Found }, /** `look`: the number of the file, not of the request. */ Facts { look: u32, facts: Facts } }
pub enum Found { Content(Content), /** A page of the PDF that is in the window already. None: it cannot be drawn. */ Page(u32, Option<Image>) }
pub enum Content {
    /// `full` (0, 0): a thumbnail, whose original is still being read. `drawing`: an SVG.
    Picture { image: Image, full: (u32, u32), drawing: bool },
    Pdf(Pages),
    Text(text::Document),
    /// Sound or a film that Windows may be able to play. A `Card` follows, which is shown with sound or if it does not work.
    Media,
    /// The window stays as it is and says that it takes long.
    Loading,
    /// Icon or thumbnail with name, kind, size and date. Also used when everything else failed.
    Card { icon: Option<Image>, lines: Vec<String> },
}
pub struct QuickLook { _p: () }
impl QuickLook {
    pub fn new(link: ToEngineLink, mail: Mailbox<AgentMsg>) -> QuickLook;
    pub fn op(&mut self, op: QuickLookOp);
    pub fn on_msg(&mut self, m: QlMsg);
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize>;
}
```
**`agent/ql/select.rs`**
```rust
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Item { pub path: Option<PathBuf>, pub name: String, pub folder: bool, /** Opening it would start a cloud download. */ pub online_only: bool, pub count: u32 }
/// Own COM thread that knows Explorer. `ask` answers through the callback, newest request wins.
pub struct Selector { _p: () }
impl Selector { pub fn start(answer: impl Fn(Option<Item>) + Send + 'static) -> Selector; pub fn ask(&self); }
```
**`agent/ql/text.rs`**
```rust
/// At most 2 MB of the file.
pub struct Document { pub lines: Vec<String>, /** The file goes on. */ pub cut: bool }
/// None: not text. Order: byte order mark, UTF-8, then the PC's own code page. Zero bytes without a mark mean "not text".
pub fn read(bytes: &[u8], more: bool, ansi: impl Fn(&[u8]) -> String) -> Option<Document>;
/// How many columns suit this text: 100, or up to 200 if that is enough for every line, because a table or wide code is hard to read with broken lines.
pub(super) fn columns(lines: &[String]) -> usize;
/// One row on the screen: the letters `from..to` of a line.
pub(super) struct Row { pub line: usize, pub from: usize, pub to: usize }
pub(super) fn wrap(lines: &[String], columns: usize) -> Vec<Row>;
/// The row with this letter.
pub(super) fn find(rows: &[Row], line: usize, from: usize) -> usize;
```
**`agent/ql/view.rs`**
```rust
//! The preview window: title, content, scrolling, resizing.
#[derive(PartialEq, Debug)]
pub enum ViewEvent { Closed, /** The picture is wanted for the window's new size. */ Again }
pub struct View { pub w: Win, .. }           // for mod.rs also `content`, `facts`, `offset`, `info`, and `pointer`, which tests replace
impl View {
    pub fn new() -> windows::core::Result<View>;
    /// The next content belongs to another file, and that begins at its beginning.
    pub(super) fn begin(&mut self, facts: Facts);
    /// Sized for the content on the monitor of `near`, shown without taking the focus. What played before stops.
    /// `near` can be none: then the monitor under the pointer.
    pub fn show(&mut self, near: Win, title: &str, c: Content) -> Option<ViewEvent>;
    pub fn hide(&mut self);
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> (Option<isize>, Option<ViewEvent>);
    /// Shows the film and its bar. If there is only sound, the content stays and gets a bar.
    pub(super) fn play(&mut self, near: Win, title: &str, p: Player);
    pub(super) fn stop(&mut self) -> Option<Player>;
    pub(super) fn player(&self) -> Option<&Player>;
    /// Something has changed that only shows in the bar.
    pub(super) fn refresh(&mut self);
    /// The most that a picture or a page can use.
    pub(super) fn room(&self, near: Win) -> Room;
    /// None: it cannot be drawn. It may come long after the document, so nothing else changes.
    pub(super) fn page_drawn(&mut self, page: u32, image: Option<Image>);
    /// After a change of what the panel says.
    pub(super) fn refresh_info(&mut self);
}
/// Between two pages.
pub(super) const GAP: i32 = 10;
pub(super) fn px(n: i32, dpi: u32) -> i32;
```
**`agent/ql/pages.rs`**
```rust
//! How big contents are shown, where the pages of a PDF lie, and which of them are kept.
/// The biggest body, in pixels. `fixed`: the user has set this size by hand.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Room { pub w: i32, pub h: i32, pub dpi: u32, pub fixed: bool }
/// In pixels. The window and the decoder both ask this, so they always agree. `drawing`: an SVG, sharp at every size.
/// Only a strip can be taller than the room. It keeps to the limits of the decoder.
pub fn picture_size(full: (u32, u32), drawing: bool, room: Room) -> (u32, u32);
/// The most that the decoder gives for one page.
pub const MOST_SIDE: u32 = 16_384;
pub const MOST_BYTES: usize = 96 << 20;
/// A page, counted from 0, and the size in which it is to be drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Wanted { pub page: u32, pub w: u32, pub h: u32 }
/// The pages of a PDF below each other. `offset` is the line of the document at the upper edge of the body, `h` the height of the body.
pub struct Pages { _p: () }
impl Pages {
    pub fn new(sizes: Vec<(f32, f32)>, ask: Sender<Vec<Wanted>>) -> Pages;
    /// The width of the widest paper, in the scale that suits page 1. In a window that the user has resized it fills the width.
    pub fn paper(&self, room: Room) -> i32;
    /// `paper`: the width of the widest paper. All pages have one scale, only what is wider still shrinks. Images of another size are kept until better ones come.
    pub fn layout(&mut self, paper: i32, gap: i32);
    pub fn count(&self) -> u32;
    pub fn height(&self) -> i32;
    /// Top, width and height.
    pub fn spot(&self, page: u32) -> (i32, i32, i32);
    pub fn visible(&self, offset: i32, h: i32) -> Range<u32>;
    /// None: not there yet. Some(None): this page cannot be drawn.
    pub fn image(&self, page: u32) -> Option<Option<&Image>>;
    /// The page in the middle of the body. At the very end it is the last one, even if that is short.
    pub fn current(&self, offset: i32, h: i32) -> u32;
    /// What is at `offset`: the page, and how much of it lies above. In the gap below a page that is more than 1.
    pub fn place(&self, offset: i32) -> (u32, f64);
    /// Where this place is now, after another `layout`.
    pub fn offset_of(&self, place: (u32, f64)) -> i32;
    /// What has to be drawn, the most urgent first.
    pub fn wanted(&self, offset: i32, h: i32) -> Vec<Wanted>;
    /// Has the worker draw what is missing. It only looks at the newest list, so every list is complete.
    pub fn request(&mut self, offset: i32, h: i32);
    /// `None`: this page cannot be drawn. If there is an image of another size, it stays. What is far away is forgotten when the memory is full.
    pub fn put(&mut self, page: u32, image: Option<Image>, offset: i32, h: i32);
}
```
**`agent/ql/info.rs`**
```rust
//! The file's facts, and the small panel that shows them below the info icon.
/// All are text already, made by a worker. None: not known yet.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Facts { pub name: String, pub kind: Option<String>, pub size: Option<String>, pub modified: Option<String> }
/// A label and its value.
pub type Line = (&'static str, String);
/// What stands below the name. `own`: what only this kind of content has. It stands between size and date.
pub fn lines(facts: &Facts, own: Vec<Line>) -> Vec<Line>;
/// Click-through and never focused.
pub struct Info { pub w: Win, pub visible: bool }
impl Info {
    pub fn new() -> windows::core::Result<Info>;
    /// `icon` and `work` are places on the screen. If the panel is open, it gets the new facts and the new place, and comes above the preview again.
    pub fn show(&mut self, name: &str, lines: &[Line], icon: Rect, work: Rect, dpi: u32, dark: bool);
    pub fn hide(&mut self);
}
```
**`agent/ql/media.rs`**
```rust
/// Plays sound and video inside `parent`, and posts `WM_APP + 1` to it when something happens. Uses COM on the calling thread.
pub struct Player { _p: () }
impl Player { pub fn open(parent: Win, file: &Path) -> windows::core::Result<Player>; pub fn toggle(&self); }
```

---

## 6. Key engine

`mbw-core::engine::Engine`: one key or mouse event in, a list of strokes and up to two commands out. No clock, no Windows calls, no allocation. It asks `Env` for facts only when a key needs them. It is written and tested in the skeleton; this section is the specification for anyone who changes it.

### 6.1 What must always hold

1. The key-up of a key that Windows saw go down always reaches Windows.
2. Everything sent in one step is balanced. With one `SendInput` call per step nothing of ours can be left down, even if the process dies right after it. `SendInput` inserts a call's events without others in between [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput . The one exception is a mouse button that the user holds down himself.
3. While on, Windows never sees Command, and never sees a lone Alt or Win tap that would open a menu.
4. A modifier the user holds and that we lifted for a moment is down again afterwards.
5. The on/off shortcut works in every state, also tapped again and again with the modifiers held.
6. After a time in which keys bypassed the hook, Command is never believed to be held when it is not. Otherwise every letter would be a shortcut: q quits, w closes.
7. The modifiers in a driver's chord are never taken for the user's.
8. Clear never changes Num Lock, and no program hears of it.
9. Displays off and sleep are asked for only when nothing of their shortcut is held any more.

Three property tests check these against a pretend Windows, with random keys (the number pad under both of its names, Num Lock on and off, and Windows' fake Shift events included), clicks and drivers' chords, changes of context, settings and driver, on/off switches, and periods in which the hooks were blind, with and without anyone noticing. Each run takes 20,000 cases per test. 400,000 each passed before the last changes to clicks and chords, not since, and never with Eject, Clear and the number pad; repeat that before a release. 28 faults planted one at a time in the engine, the table, the context and the settings, and later 71 more, were all caught by the tests [M]. Of 39 in the lines for Eject, Clear and the number pad, here and in the other crates, 37 were caught at once; one showed a missing test, which was added, and one a condition without effect, which was removed [M]. The pretend Windows is a model: real behaviour is tested in section 16.

### 6.2 State

Per virtual key: `Up`; `Passed` (Windows saw it); `Hidden` (we swallowed it); `Repeats` (swallowed, and its action repeats while held); `Types` (swallowed, and its Option character repeats). A key keeps the treatment its key-down got until its key-up, whatever changes in between: settings, on/off, released Command. Plus: switcher state (closed, open, cancelled), "cycling windows", "Alt is lone so far", "Windows' own switcher is open", pending accent, time of the last typed character, time of the last rename, time of the last event, how much of a driver's chord has come, which held modifiers are the driver's (6.8), the click that got Control (6.9), under which name each key of the number pad went down, the displays off or sleep that waits for the hand (6.10), what the last key selected, and whether it was cmd+K in a code editor.

Repairs, because a hook can miss events (UAC, lock screen, administrator windows, a dropped hook):
- At every key-down, visible keys and Win keys that we passed and that Windows itself says are up are forgotten.
- When we start hiding a key that Windows believes is down, its key-up is sent.
- A key-up we cannot explain passes. A hidden key's key-up passes too if Windows believes the key is down.
- `stale`: a hidden key without any event for 30 s was probably released unseen. A key that is really held repeats, so its events keep coming. The one exception is a Command held still for 30 s after another key was pressed; it then has to be pressed again. While clicks or the wheel get their Control from it, the limit is 3 minutes: cmd+A and then cmd+click on one file after the other must not end with a plain click that loses the selection.
- `resync` forgets a shortcut key that is still held, for example Z of cmd+Z. Windows never saw it, so its next repeat would arrive as a typed z. So this one key stays hidden as long as it goes on repeating (`Engine::lost`): until it is released, another key is pressed, or it was silent for 1.1 s. A busy PC brings one `resync` after the other, so the next one does not forget it either, unless Windows has seen every key since then.
- `resync` after a known blind period adopts Windows' view. The Win key needs a decision, because Windows does not know that a hidden Command is down:

| `resync(win_is_real)` | Used after | A Win key that Windows says is down |
|---|---|---|
| `false` | unlock, resume, UAC, keyboard removed, dropped hook, entering an administrator window | is released in Windows and forgotten. If the user does still hold Command, it has to be pressed again |
| `true` | Windows' own hotkey switched us on; an administrator window was in front and Windows saw every key | is released in Windows and stays Command. A toggle key that is still down is hidden and does not toggle a second time |

**What is selected.** cmd+Backspace selects to the start of the line and deletes that. With text selected already, Shift+Home would only move the free end of the selection: other text would go, or nothing. So after cmd+A, after shift with an arrow key, Home, End or a page key, and in the rename box that opens with the name selected, the shortcuts that select and delete send only the delete key, once. The user's own F2 opens the same box, and a shortcut pressed before the box is there does nothing and keeps the memory. Copying keeps it too; any other key and a change of focus end it. A selection made with the mouse stays unknown, and `LIMITS` says so. Nor does the hook see a plain click that ends a selection: cmd+A, a click into the same text, then cmd+Backspace deletes one character, and the next cmd+Backspace the line.

**cmd+K cmd+C** in VS Code and Visual Studio comments lines. cmd+C is Ctrl+Insert there, which these chords do not know. So right after cmd+K, for 4 s and with the same focus, it is the real Ctrl+C. The editors wait 5 s, and later Ctrl+C would interrupt a program in their terminal.

### 6.3 Modifiers

| Physical key | Windows sees | Why |
|---|---|---|
| left/right Win = Command | nothing | rule 3 |
| left/right Alt = Option | the real key | option+click, option+drag, Alt+F4, Alt+Tab keep working |
| Control, Shift | the real key | physical ctrl+C must interrupt in terminals |

Passing Alt has one side effect: releasing Alt with no other key in between opens the menu bar. The engine tracks "lone Alt" and taps an unassigned key (0xE8) before the release. The same mask goes before any Win release we send. AutoHotkey uses this method [D] https://www.autohotkey.com/docs/v2/lib/A_MenuMaskKey.htm . Consequence: tapping Option alone never opens a menu bar. That is wanted.

When a shortcut needs other modifiers than the user holds, the visible ones are lifted, the keys sent, and the modifiers put back, all in the same batch.

**option+Tab** opens Windows' own switcher, which ends as soon as Alt goes up. So after option+Tab every key passes unchanged until the last Option key is released: no Option characters, no option+arrow.

### 6.4 Order of decisions at a key-down

1. On/off shortcut. Checked before everything, also when the key looks like a repeat.
2. Key already held: repeat its first treatment.
3. Modifier key: 6.3.
4. Tab that completes a chord of Magic Utilities: 6.8. While the app is off it is not looked for.
5. Off: pass.
6. Clear, that is Num Lock: always hidden (6.10). While a shortcut is recorded or the overlay is up it sends nothing.
7. Windows' own switcher is open: pass, except Eject.
8. Recording a shortcut for the settings window: report the chord, hide the key.
9. Screenshot overlay is up: Space and Esc go to the overlay, all other keys are hidden.
10. App switcher is open: its keys, all others hidden.
11. Eject, that is Insert: always hidden (6.10).
12. Quick Look is open and Explorer has the focus: Space, Esc, cmd+W close it, Return is hidden, navigation keys pass and also announce "selection may have moved".
13. Option characters and pending accents.
14. Rename box expected (6.5).
15. Space within 1 s after a typed character belongs to Explorer's type-to-select: pass.
16. The table in `rules.rs`.
17. Not in the table: with Command held the key is dropped, otherwise it passes.

### 6.5 The rename box that is not open yet

After Return (F2) or shift+cmd+N the list keeps the focus until Explorer opens its box. Someone who types on at once would get a second F2 from the Return that ends the name, and cmd+Backspace would recycle the file. So after either shortcut, while the focus still reads as list or desktop and the last key was less than 2 s ago: Return and Space pass; Return, Esc and Tab end the wait; Backspace, arrows up and down, O, I and K are dropped if Command or Control is held. As soon as another place has the focus, the normal rules apply. How long Explorer really takes is unknown [B]: live test 12.

### 6.6 Repeats

Auto-repeat re-runs an action only if it is marked as repeating and the modifiers are the same as at the key-down. Quit, close, lock, screenshots and mode switches never repeat. A shortcut key still held after Command is released does not start typing. **Select-then-delete also stops when the focus changes**, or ctrl+K held in a rename box would go on in the file list. An Option character repeats while Option is held; accents and composed letters do not.

### 6.7 Option characters

Table: 47 keys plus Space from Unicode CLDR 42 (`en-t-k0-osx`), five dead keys: option + `` ` `` , E, U, I, N. `option+E, E` gives é. An accent followed by a letter it cannot combine with gives accent plus letter, as Apple documents [D] https://developer.apple.com/library/archive/technotes/tn2056/_index.html . Backspace and Esc cancel an accent; a change of focus forgets it. Characters are sent as `KEYEVENTF_UNICODE` with Alt lifted. Ten option+shift characters rest on CLDR alone, because a second source disagrees; they are listed in `shell.md` 9.1.

Off in Blender and games (`OwnKeys`) and while a classic menu is open. With "left Option only", right Option types no characters; everything else, such as option+arrows and the on/off shortcut, works with it as well.

### 6.8 Chords of a driver

Magic Utilities turns Mission Control into Left Win + Tab and Launchpad into Left Ctrl + Left Alt + Tab. The events follow each other within 0.3 to 1.4 ms, are held as long as the key, and are released modifiers first [M]. Two keys pressed by hand come in two reports of the keyboard, normally 8 ms or more apart [M]. The engine takes 4 ms as the limit, measured at the start of the callback (`KeyEvent::at_us`), and only between fresh presses. Windows' own time stamps must be within 20 ms as well, in case the hook thread wakes up late.

`Integration` decides what a chord does (11.3): Task View and Start; or, with the dropdown on Off, what the driver meant (Task View, Windows' list of windows); or nothing special if there is no such driver. Its modifiers do not count as Command, Control or Option for other keys. For Start, Control and Option are first released in Windows behind the mask key, or the Win tap would not be one.

- **A hand that hits cmd and Tab within one report of the keyboard cannot be told from the driver.** Task View opens instead of the app switcher; if Tab goes up first, it was a hand, and cmd counts again. Only while Magic Utilities is found or chosen. It is in `rules::LIMITS`.
- Command already held, then the Mission Control key: only Tab arrives, so the app switcher opens.
- Left Control or left Option already held, then the Launchpad key: not recognised, Windows shows its own list of windows.
- Between the installation of the driver and the next `devices::look`, its Mission Control key acts like cmd+Tab.
- While a shortcut is recorded, such a key is reported as Tab, which is what it really sends and which is refused. Reported as F3 it would be accepted and never work, because only fn sends F3.

### 6.9 cmd+click and cmd+scroll

Only the main button and the wheel, only while Command is held, and only if the setting is on. Control is down **for the instant of the event**: Control down, mask, button down, Control up, and the same around the release. It is not held in between, so nothing of ours can stay down, and keys typed while the button is held are not changed. The mask key keeps the Control tap from counting as a lone one (pointer locator, layout switch).

The release decides. A browser looks for Control there, and it takes a press and a release on the same link for a click although the hand slipped. A drag of files that ends with Control is a copy.

| How far the pointer went, to one side, at the farthest | Release |
|---|---|
| less than Windows' distance for a drag (4 pixels here [M]) | with Control |
| from there to 59 pixels, in Explorer, a file dialog or Excel | plain: that is a drag there, also if a busy Explorer has not begun it yet |
| from there to 59 pixels, elsewhere | with Control, unless Windows' drag and drop is running |
| 60 pixels or more | plain, whatever the program says |

- **Is drag and drop running?** Then the window that has captured the mouse (`GetGUIThreadInfo(0)`) is of the class `CLIPBRDWNDCLASS`: measured for `DoDragDrop` and `SHDoDragDrop` with a program of our own [M]. If Windows does not answer, it counts as a drag.
- **60 pixels**: PowerPoint and Excel drag shapes by themselves, where nobody can see it. Chromium begins to drag a link after 40 points [B], and that is 60 pixels at 150 %.
- **What is left**: a cmd+drag of less than 60 pixels in a program that drags by itself ends like a Ctrl+drag, so a shape in PowerPoint would be copied. A cmd+click with 60 pixels of movement on one large button is a plain click.
- **cmd+drag is a plain drag.** It moves files on the same drive and copies them to another one, as always in Windows. Holding shift when letting go moves them there as well. This is in `rules::LIMITS` and next to the switch. Sending Shift ourselves was rejected: Explorer would have shown "Copy" the whole time and then moved.
- **Clicks stay plain** in the app switcher, the screenshot overlay, while a shortcut is recorded, while the user holds Control himself, and over a window with higher rights than ours, because Windows would drop ours without an error. If Windows refuses the batch, the real click goes through.
- shift+cmd+click on a taskbar button equals Ctrl+Shift+click: Windows starts the program as administrator and asks first.

### 6.10 Eject, Clear and the number pad

**What the driver sends** (Magic Utilities 3.1.6.4). Clear set to NumLock: `VK_NUMLOCK`, scan code 0x45 [M]. Clear or Eject set to Off: nothing at all, not even Raw Input [M]. Eject set to Delete cannot be told from the forward-delete key [M]. **Eject set to Insert is not measured yet**: expected is what every Insert key sends, `VK_INSERT`, scan code 0x52 with the flag for extended keys [B]. Live test 49.

**Eject** is Insert with that flag, only while `Integration::hears_eject` and the switch in settings say so. Insert without it is the 0 of the number pad. What we send ourselves for terminals (Ctrl+Insert, Shift+Insert) and what other programs send never reaches the engine (9.1).

| Press | Result |
|---|---|
| Eject | `EjectDrives` |
| ctrl+Eject | `PowerDialog` |
| ctrl+shift+Eject | `DisplaysOff`, after everything is up |
| option+cmd+Eject | `Sleep`, after everything is up |
| any other modifiers | nothing, and Insert does not reach the program |

- It never repeats. Left and right modifiers are equal, and their order does not matter.
- In the app switcher, in Windows' own list of windows (option+Tab) and under the screenshot overlay it does nothing. While a shortcut is recorded it is refused, because Insert has no name there.
- **While the app is off it is a plain Insert.** If Eject was held while the app was switched off, it stays hidden until it comes up, and the hook stays as long.
- **Waiting for the hand.** Letting go of any key wakes the displays and the PC, and Windows does not know the keys we hide. So the engine keeps the command until Eject and all modifiers are up, whichever comes last, and only then sends it. After 10 s it forgets it. So it does when another key is pressed, the app is switched off, the PC is locked, or the hook was blind: a PC that goes to sleep out of the blue is worse than a key that did nothing.

**Clear** is `VK_NUMLOCK`, on every keyboard, with or without a driver: Esc in Calculator, Delete in Excel and Google Sheets, elsewhere `VK_CLEAR`. Sheets is known by the title of the browser window (`names_a_sheet`), which is read with `InternalGetWindowText`, so the browser is not asked. It is read only at that moment, only in Firefox and Chromium browsers, and neither kept nor logged. Google in another language uses another name and is not recognized. In Excel it is `VK_CLEAR` too while a list or a menu has the focus. Shift changes nothing; with option or cmd it does nothing. With Control, Windows calls the same key Pause, and it passes: ctrl+Pause interrupts programs. It does not repeat.

- **Num Lock never changes.** Windows switches its own note about Num Lock before it asks the hook [D, PowerToys' source], so hiding the key is not enough. The engine therefore adds a second press (`Stroke::NumLock`): up and down again, like the finger. It carries the mark `inject::HIDDEN`, our hook hides it as well, and only Windows' note sees it. PowerToys does the same. No program hears of either press, and the lamp should not either [B]. A hook of another program that was installed after ours is asked first and sees both.
- The repeats of a held key switch nothing, because the key counts as down.

**Number pad.** Windows calls these keys by two names, digit or cursor key, and chooses by Num Lock and by Shift. With Num Lock on and Shift held it even sends a false release of Shift before the key and a false press after it. Shift or Num Lock can change while a key is held, so it can come up under another name than it went down.

- The scan code without the flag for extended keys says which key it is (`rules::digit`), so the arrow keys and Insert next to the pad are never touched. The engine keeps each key under the name of its digit, whatever Windows calls it.
- A key that comes up under its other name also ends the first one (`one_name`). Otherwise it would stay down in Windows and not work the next time.
- The false Shift events pass and are treated like the user's own, so a digit typed with Shift arrives as a plain digit.
- With option a key that arrives under its other name goes out as the digit, with Alt kept down. Alt codes would work under either name, but Alt with the 4 of a cursor key is Alt+Left, which leaves a web page. That Windows builds the character from digits that we send is [B]: live test 53. With cmd they are the digit, and only cmd+0 is a shortcut there: it resets the zoom.

---

## 7. Default shortcuts

This table describes `rules.rs`, which is the truth. "Send" means real key events. Anything with Command that is not listed is dropped and reaches nobody.

**Everywhere, terminals included**

| Press | Result | Sent or done |
|---|---|---|
| cmd+Tab, shift+cmd+Tab | app switcher, forwards / backwards | `Switch(..)` |
| cmd+`` ` ``, shift+cmd+`` ` `` | next / previous window of this app | `Cycle` |
| cmd+Q | quit | `QuitApp`; Firefox: Ctrl+Shift+Q |
| cmd+M | minimise | `Minimize` |
| cmd+H | hide | `HideApp` |
| cmd+Space | Windows Search | Win+S |
| ctrl+cmd+Space | emoji panel | Win+. |
| ctrl+cmd+Q | lock | `Lock` |
| option+cmd+Esc | Force Quit window | `ForceQuit` |
| ctrl+cmd+F | full screen | F11 |
| shift+cmd+3, ctrl+shift+cmd+3 | copy the monitor under the pointer | `Shot` |
| shift+cmd+4, ctrl+shift+cmd+4, option+shift+cmd+4 | copy an area or window, no file | `Shot` |
| shift+cmd+5 | Snipping Tool | Win+Shift+S |
| ctrl+option+cmd+Esc | app on / off (changeable) | `Toggle` |
| cmd+click, cmd+scroll | as with Ctrl: new tab, select several, zoom. cmd+drag is a plain drag | Ctrl for the instant of the event (6.9). Not in the switcher or the overlay |
| shift+cmd+[ / ] | previous / next tab | code editors, Firefox, Chromium: Ctrl+Page Up / Down, which go by position. Visual Studio: Ctrl+Alt+Page Up / Down [D] https://learn.microsoft.com/en-us/visualstudio/ide/default-keyboard-shortcuts-in-visual-studio . Others: Ctrl+Shift+Tab / Ctrl+Tab |
| shift+cmd+Q, option+cmd+H, option+cmd+M | nothing (Mac meanings that were not asked for) | |

**Top row, bare key, media mode, Apple keyboard connected**

| Key | Result |
|---|---|
| F1 / F2 | brightness of the monitor under the pointer, 1/16 per press, repeats |
| F3 | Task View (Win+Tab) |
| F4 | Start menu (Win tap) |
| F7 / F8 / F9 | previous / play-pause / next |
| F10 | mute |
| F11 / F12 | volume, three taps of 2 % per press, repeats |
| option+shift + F1, F2, F11, F12 | fine steps: 1/64 of the brightness, one volume tap |
| F5, F6, F13 to F19 | the real key |
| any F-key with ctrl, option or shift | the real key with that modifier |
| any F-key with cmd | Ctrl + F-key |

This table is for a keyboard without a driver, or with the dropdown on Off. With Magic Utilities its driver does the row and fn+F1 to F12 are the real keys; we add Task View, Start (6.8) and brightness (11.2). With another driver only F3 and F4 are ours. The table is in 11.3.

**Eject and Clear**, on every keyboard (6.10)

| Press | Result |
|---|---|
| Eject, that is Insert, with Magic Utilities | window with the drives that can be ejected |
| ctrl+Eject | asks: restart, sleep, shut down |
| ctrl+shift+Eject | displays off |
| option+cmd+Eject | sleep |
| Clear, that is Num Lock | Calculator: Esc. Excel, Google Sheets: Delete. Elsewhere `VK_CLEAR`. Num Lock stays as it is |

**Number pad, every keyboard.** 0 to 9 and the point type themselves even when Num Lock is off or Shift is held: the key arrives as a cursor key with a number pad scan code and goes out as `VK_NUMPAD0` to `9` or `VK_DECIMAL`, which type their digit without Num Lock [M]. With ctrl it is ctrl+digit. With cmd only 0 does something: it resets the zoom. With option it is Alt with the digit (Alt codes). `=` types `=` (Windows would send Clear, scan code 0x59 [M, translation only]).

**Text, outside terminals.** Shift extends the selection where it makes sense. Where two keys are sent, the first selects and the second deletes; if a key has selected something just before, only the second is sent (6.2).

| Press | Sent | Exceptions |
|---|---|---|
| cmd+left / right | Home / End | Excel, Blender, games: Ctrl+arrow |
| cmd+up / down | Ctrl+Home / Ctrl+End | Excel, Blender, games: Ctrl+arrow. File lists: see below |
| option+left / right | Ctrl+left / right | lists, menus, Blender, games: Alt+arrow passes |
| option+Backspace | Ctrl+Backspace | classic edit boxes: Ctrl+Shift+Left, Backspace. Lists, menus: the real key |
| option+forward-delete | Ctrl+Delete | classic edit boxes: Ctrl+Shift+Right, Delete. Lists, menus: the real key |
| cmd+Backspace | Shift+Home, Backspace | Excel, menus, lists: nothing. Mail and `Tool` programs: only in classic edit boxes. File lists: see below |
| ctrl+A / ctrl+E | Home / End | terminals, Excel, Blender, games, lists, menus: the real key. `Tool` programs: only in classic edit boxes |
| ctrl+K | Shift+End, Delete | as ctrl+A. In Explorer, file dialogs and mail programs only in classic edit boxes |

**Files: Explorer lists and the desktop.** Return and Space need that exact focus; in rename, address and search boxes they type.

| Press | Sent or done |
|---|---|
| Return (not the keypad's Enter) | F2 (rename) |
| Space | Quick Look |
| cmd+O, cmd+down | Return (open) |
| cmd+up | Alt+Up (enclosing folder) |
| cmd+Backspace | Delete (Recycle Bin). With shift, option or control: nothing, so that Shift+Delete can never happen |
| shift+cmd+N | Ctrl+Shift+N |
| cmd+I | Alt+Return (properties) |
| cmd+[ / cmd+] | Alt+left / Alt+right (also in browsers) |
| cmd+D | nothing, also in every file dialog and every list (Ctrl+D would delete) |

In Open and Save dialogs cmd+O, cmd+down, cmd+up and shift+cmd+N work too; Return and Space keep their Windows meaning there.

**Other apps**

| Press | Sent | Exceptions |
|---|---|---|
| cmd+W | close the window (`CloseWindow`: the X button, so the program can still ask about unsaved work) | Ctrl+W in browsers, code editors, Claude [M, its menu], Explorer, Excel, mail and the `Tabs` list (Notepad, Obsidian, Word, PowerPoint, ...). Visual Studio: Ctrl+F4 |
| cmd+C / cmd+V | Ctrl+C / Ctrl+V | code editors, Claude, Visual Studio: Ctrl+Insert / Shift+Insert, which also work in their terminals. Right after cmd+K the real Ctrl+C (6.2) |
| cmd+D | Ctrl+D | Claude: nothing (its terminal would end the shell). Mail programs: nothing, also with shift. In Outlook Ctrl+D deletes contacts and tasks, and Ctrl+Shift+D a conversation [D, Microsoft's list of Outlook shortcuts] |
| shift+cmd+Z | Ctrl+Y | Blender, games, JetBrains programs: Ctrl+Shift+Z. In the last ones Ctrl+Y deletes the line |
| cmd+F | Ctrl+F | Outlook: Ctrl+E, its search [D for the classic one, B for the new one]. Ctrl+F forwards the message there |
| ctrl+cmd+F | F11 | Visual Studio: Shift+Alt+Return, because F11 starts the program step by step. Excel: nothing, because F11 adds a chart |
| cmd+comma | Ctrl+, | Explorer, Firefox: `AppSettings` (section 11.10). In Visual Studio Ctrl+, is its search. In Chromium browsers it does nothing |
| cmd + letter, digit, punctuation, Return, arrow, F-key | the same with Ctrl (shift and option are kept) | never Ctrl+Alt+F-key |

VS Code and Claude hold an editor, a file list and a terminal in one window, and the hook cannot see which one has the focus. Copy and paste are right in the editor and the terminal. Not right, and told to the user (`LIMITS`): in their terminals cmd+Z, ctrl+K and cmd+Backspace act as in the editor, in VS Code's also cmd+D; VS Code's file list copies and pastes only with Ctrl+C and Ctrl+V [M, read from the installed version], so the page offers two lines for `keybindings.json`. Do not offer a line that blocks Ctrl+D in the terminal: it would also block the physical ctrl+D.

**Terminals.** An allow-list, because Ctrl+letter is destructive in shells. Physical ctrl+anything is untouched.

| Press | Windows Terminal | cmd.exe, PowerShell windows | Git Bash (mintty) | others |
|---|---|---|---|---|
| cmd+C / cmd+V | Ctrl+Insert / Shift+Insert | same | same | same |
| cmd+W | Ctrl+Shift+W | close window | close window | close window |
| cmd+T, N, F, A, K | Ctrl+Shift+letter | nothing | N: Alt+F2, F: Alt+F3 | nothing |
| shift+cmd+T, N, W, F, P | Ctrl+Shift+letter | nothing | nothing | nothing |
| cmd+1 to 9 | Ctrl+Alt+digit | nothing | nothing | nothing |
| cmd+plus, minus, 0 | Ctrl+same | nothing | Ctrl+same | nothing |
| cmd+comma | Ctrl+, | nothing | nothing | nothing |
| cmd+left / right | Home / End | same | same | same |
| cmd+up / down | Ctrl+Shift+Home / End (scroll) | nothing | nothing | nothing |
| cmd+Backspace | Ctrl+Home (deletes to the line start in PowerShell and cmd.exe, **not in an Ubuntu tab**) | same | Ctrl+U | Ctrl+Home |
| option+left / right | Ctrl+left / right | same | same | same |
| option+Backspace | Ctrl+Backspace | same | Ctrl+W | Ctrl+Backspace |

The Windows Terminal column matches the defaults file of the version installed here [M]. cmd+K is bound there to clearing the buffer. This user's Windows Terminal has an Ubuntu profile [M]; the Shortcuts page gives two lines for `~/.inputrc`. The second is for option+Backspace: Windows Terminal passes Ctrl+Backspace on as Ctrl+H, and bash deletes one character for that [R]. Not tried here: live test 9. Ctrl+W instead would be wrong in cmd.exe, and the hook cannot tell the tabs apart.

---

## 8. Context

`focus.rs` is written. At key-down, and only for keys that need it:

- **Place**: `GetGUIThreadInfo(0)`, then the class names of the focused window, its parent and its root (`classify_place`). File lists are recognised exactly; any other standard list, tree, list box or grid, also inside a .NET wrapper, is `List`. Anything unknown is `Other`, which means "ordinary typing". Caret checks are useless: Explorer's address and search boxes have none [M].
- **App**: class of the foreground window, else the file name of its program (`classify_app`). A Store app such as Calculator sits in a frame of class `ApplicationFrameWindow` that belongs to Windows; there the program of the window inside the frame counts (`apps::process_behind`, two more calls, none of which waits for the program). Cached for one window; window handle, thread and that process must all match, so a Store app is recognised as soon as it has come into its frame.
- **Mouse**, only while Command is held: the process of the window under the pointer and whether it has higher rights (never asked while we run as administrator), Windows' distance for a drag, and at the release of a click that moved, the window that has captured the mouse. If Windows does not answer, the event stays plain.
- Measured on this PC: place 1.7 µs median, 80 µs worst; app 10 µs median, 2 ms worst, only on the first key in a new window [M].

No call sends a message to another program, so a hung program cannot delay the keyboard here.

Consequences of not knowing more:
- ctrl+A/E/K, Option characters and text navigation act in every app that is not on a list, also when no text field has the focus. The user can switch the features off separately, or the whole app with one click. Text fields are not detected in version 1 (decision 8).
- **Remaining risk:** a program that draws its own list (web pages, Electron, Qt, WinUI) looks like a text field. ctrl+K there may mark items and press Delete. Known cases where that does damage are on the `Tool` list: Task Manager, Registry Editor, MMC consoles, Photos. Add others when they turn up.
- If a class name changes in a later Windows, Finder keys and Quick Look stop working in Explorer and Space types a space. Nothing dangerous happens: an unknown file list still counts as `List`.
- Games are recognised by the window classes of common frameworks (GLFW, Unreal, Unity, SDL) [B]. A game with its own class needs the off switch.

---

## 9. Hook thread

### 9.1 Callback

```rust
unsafe extern "system" fn proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 0. dwExtraInfo == inject::HIDDEN (Num Lock switched back, 6.10): return 1.
    // 1. code != HC_ACTION, or dwExtraInfo == inject::TAG, or LLKHF_INJECTED: CallNextHookEx, nothing else.
    // 2. KeyEvent from KBDLLHOOKSTRUCT. vkCode is already left/right specific.
    // 3. probe.new_event(); let v = engine.on_key(ev, &mut probe, &mut out);     inside a RefCell borrow
    // 4. END the borrow. inject::send(out.strokes()) re-enters this function for our own events (step 1).
    // 5. for c in out.cmds(): Toggle is handled here (9.4). Shot { area: true } also does MODES.overlay.set(2000). Then sink(c).
    // 6. count, keep the longest time. Swallow: return 1. Pass: CallNextHookEx.
}
```

Injected events of **other** programs pass untouched, so remote control, on-screen keyboards and macro tools behave as on plain Windows.

The order matters when the verdict is Pass and there are strokes: what we send arrives before the passed key.

**The mouse hook.** A second hook, `WH_MOUSE_LL`, exists only while Command is held, and until a press we handled is released. It is installed and removed on the hook thread by a posted message, never inside a callback. An event sent inside a hook arrives after the one being handled, so the original is hidden and sent again within the batch. Events of programs pass. If Windows drops this hook, clicks are plain until Command is pressed again. The beat (100 ms) notices a release that went by unseen. In front of an administrator window, while we have normal rights, there is no mouse hook: nobody would tell us that Command is released.

Both functions that Windows calls only take the time and hand over to an ordinary function, so tests can call those with events of their own.

### 9.2 Staying installed, and noticing missed keys

Windows removes a hook that is too slow, at most 1000 ms, without telling the app [D] https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc . A hook with normal rights sees nothing while an administrator window has the focus [D] https://learn.microsoft.com/en-us/windows/powertoys/administrator . Both leave keys half seen.

"Reinstall" means: install the new hook, then remove the old one, without handling messages in between. That is safe while keys are held, because the engine's state is kept.

| Event | Noticed by | Action |
|---|---|---|
| unlock, resume, remote session change, **a keyboard was removed** | main: session and power messages, `DBT_DEVICEREMOVECOMPLETE` for keyboard interfaces | `HookMsg::Blind`: reinstall, `resync(false)` |
| end of a desktop switch such as UAC | hook thread: `EVENT_SYSTEM_DESKTOPSWITCH` | the same |
| **administrator window comes to the front**, only while we run with normal rights | hook thread: `EVENT_SYSTEM_FOREGROUND`, then `launch::is_higher` (1.6 µs median, 64 µs worst [M]) | `resync(false)`: Command is let go, its key-up will not reach us |
| the administrator window loses the front | the same | `resync(true)` |
| Windows dropped the hook | hook thread, every 60 s: reinstall, **whether keys are held or not**. If removing the old hook fails, Windows had already dropped it | count it in `shared.dropped`, `resync(false)` |
| `engine.stale(now, limit)`, or a hidden key and as long without any key since the last `resync` (`stale` counts from the last key and has none then). The limit is 30 s, and 3 minutes while the mouse is used with Command | hook thread, with the beat | reinstall, `resync(false)` |
| **the hook thread stood still**: 300 ms or more since its last beat | hook thread, at the next key, click or beat, whichever comes first | `resync(false)` before the key is looked at; with the beat also reinstall |
| a callback took 250 ms or longer: Windows may have gone on without it | hook thread, with the next beat | reinstall, `resync(false)` |

**Why the gap between two beats counts.** Windows calls the hook by a message to its thread. If the thread gets no processor time for longer than Windows' limit, the event goes on without us, and the hook **stays installed**: Microsoft's own people speak of ten timeouts before Windows removes it [R]. So neither the time inside the callback nor the reinstall shows it. If the release of Command was lost like that, every typed Q would quit an app until Command is tapped again [M, pretend Windows: 180 of 180]. The beat is lost in the same moment. A key that comes before the next beat is checked first, and a Command pressed after the gap stays. How often this happens on a real PC is unknown; `live` prints the longest gap. The limit is 300 ms, because Windows waits about that long [R] if `LowLevelHooksTimeout` is not set, and here it is not [M]. A beat every 100 ms makes sure that a pause of that length always shows, and that one late beat is no false alarm.

Administrator windows are common here: Task Manager starts elevated without a prompt [M, its manifest], and a driver tool runs elevated all the time [M]. Whether a Bluetooth keyboard that drops out also counts as removed is unknown [B]; if not, `stale` repairs it after 30 s.

**Never register raw keyboard input in the engine process.** Reported to switch off the process's own hook while one of its windows has the focus [R]: https://github.com/tauri-apps/wry/issues/1761 . The `media keys` thread (11.2) reads one collection of the keyboard through a file handle; that is not raw input and does not touch the hook.

### 9.3 Sending

`inject::inputs` fills the `INPUT` array, `send` calls `SendInput` once. Every event carries the scan code; arrows, Home, End, Page keys, Insert, Delete, both Win keys, right Control, right Alt and the media keys carry `KEYEVENTF_EXTENDEDKEY`. Without it Shift+Home is Shift plus a number pad key, which does not select when Num Lock is on [B]. The function is written and tested on the array itself. Clicks and wheel turns (6.9) go the same way. A hook hears of the main button, `SendInput` wants the side, so a swapped main button is asked for.

If live test 3 shows stalls, set `INJECT_ON_WORKER` in `hook.rs`: strokes go through a queue to one thread that only calls `inject::send`. The key order can then be wrong for very fast typing, which is why it is not the default. `SendInput` to a program with higher rights fails without an error [D, same page as in 6.1]. That is why the app runs as administrator.

**After every batch** the hook thread looks whether the user has meanwhile let go of a Shift, Control or Option key that the batch pressed again, and releases it. Normally no key can come in between; if Windows loses patience with the callback, one can, and the key would stay down for good.

### 9.4 On and off

- **Shortcut while on**: handled in the callback itself. `engine.set_enabled(false)`, send its strokes, store `shared.enabled = 0`, tell the sink. **The hook is removed as soon as `!engine.hiding()`**, without a time limit: Windows never saw Command go down, so its release must be swallowed. Until then a second tap toggles again through the engine.
- **Shortcut while off**: there is no hook. `RegisterHotKey(MOD_NOREPEAT | ..)` on the main thread fires; main sends `Enable { on: true, by_hotkey: true }`, which ends in `resync(true)`, so the held modifiers go on working. It stays registered while on. Our hook hides Win, so Windows should not fire it then [B]. If it fires anyway, main ignores it for 300 ms after a `Toggle` from the hook. If it fires without one, our hook is dead, and toggling is right. **`engine/mod.rs` has to build this rule** (`examples/live.rs` shows it). Its price: a real second press within 300 ms is ignored too if it comes through Windows' hotkey.
- A test taps the shortcut six times with the modifiers held, starting on and off, quickly and slowly, with single modifiers released in between: it toggles every time and leaves no key down [M, pretend Windows].
- **Hotkey taken by another program**: `watch: true`. The hook stays installed while off, passes everything, and only looks for the shortcut. Settings shows a note.
- **Tray click**: main sends `Enable { by_hotkey: false }`. If `shared.enabled` has not changed after 500 ms, main writes it and ends the process with `exit::RESTART`. The guard starts a fresh engine in the wanted state. So the click works even if the hook thread hangs, and ending the process removes the hook at once.
- **Off also closes everything of ours that is open**: the engine resets the switcher, main sends `DeskMsg::Reset` and `FromEngine::CloseAll` (overlay and Quick Look) and clears `MODES`. The same happens at lock.

---

## 10. cmd+L

Windows locks the PC on Win+L before any hook can stop it [D] https://learn.microsoft.com/en-us/windows/powertoys/keyboard-manager . So cmd+L (address bar) locks the PC. **Version 1 changes nothing about that** and says so on the Shortcuts page. No code is prepared for it: the user has not been asked, and the only way round is a Windows security policy.

If the user says yes to question 1, it becomes its own small project with these conditions:
- `DisableLockWorkstation = 1` under `HKEY_USERS\<user's SID>\...\Policies\System`, which only administrators may write [M]. Set only while Command is held and for 2 s after. While it is set, no way of locking works, reportedly also not on sleep [R].
- **The opt-in may not live in the settings file or come through the pipe**, or any program of the user could have the elevated engine switch locking off. It is stored where only administrators can write and changed through the installer role with a UAC prompt.
- Nothing is written before the first use. Create the key with `REG_OPTION_VOLATILE` and check the reported disposition: the flag is ignored if the key exists, and then the value would survive a sign-out [D, `RegCreateKeyExW`]. The key does not exist here today [M]. If it exists by then, do not offer the switch.
- Clean-up at engine start, exit, off, sleep, before our own lock, by the guard after a crash, and at uninstall.
- Whether Windows reads the value quickly enough is [B]. Try it by hand first.

---

## 11. Features

### 11.1 Routing in `engine/mod.rs`

| `Cmd` | Goes to |
|---|---|
| `Toggle`, `Recorded`, `Lock`, `ForceQuit`, `EjectDrives`, `PowerDialog` | main |
| `Switch`, `Cycle`, `CycleEnd`, `QuitApp`, `CloseWindow`, `Minimize`, `HideApp` | desk |
| `Brightness` | bright, `try_send` |
| `Shot`, `Overlay`, `QuickLook`, `AppSettings`, `DisplaysOff`, `Sleep` | main, then the agent through the pipe. Without an agent, displays off and sleep do nothing; they are not kept for later |

The `media keys` thread (11.2) feeds the same queue as `Brightness`. Volume, music, Task View, Start, Search and emoji are plain strokes and need no thread. A lone Win tap opens Start; if live test 6 shows that it does not, main calls `DefWindowProcW(own window, WM_SYSCOMMAND, SC_TASKLIST, 0)` instead, which is documented to open Start [D] https://learn.microsoft.com/en-us/windows/win32/menurc/wm-syscommand . `Lock` is `LockWorkStation()`; no `WTS_SESSION_LOCK` within 2 s: tray message "Could not lock the PC".

If the agent does not come back (14.1) or a helper window cannot be opened, a tray message says so.

### 11.2 Brightness and its indicator

- `SetVCPFeature` / `GetVCPFeatureAndVCPFeatureReply`, code 0x10, on the monitor under the pointer. Both monitors answer reads; about 60 to 80 ms each [M]. They do not always: the HP refused every read for a while with "invalid message" and later answered again, the Dell did so twice for a moment [M]. Writing was never tried.
- **A physical monitor handle of 0 is normal here** [M]. Do not test it. **Never call `GetMonitorCapabilities`**: 2 s, and it fails on the HP although brightness works [M].
- Collect queued steps, clamp, call `show` with the target, write once. Keep the value for 5 s, then read again. Three tries, 50 / 150 / 400 ms apart; on an invalid handle reopen once. Still failing: `level: None`, shown as "This display does not take brightness commands". Such a monitor is not asked again for 2 s, or a held key would wait almost a second per press.
- `Forget` on `WM_DISPLAYCHANGE`, device change and resume.
- Indicator: 1.2 s, bottom centre of that monitor, `WS_EX_LAYERED | TRANSPARENT | NOACTIVATE | TOOLWINDOW | TOPMOST`, `WDA_EXCLUDEFROMCAPTURE`. The volume keys bring Windows' own display.

**With Magic Utilities (`consumer.rs`)** F1 and F2 send no key but media keys (usages 0x70 and 0x6F on page 0x0C) in a report of their own [M]. On a PC without a built-in display nobody acts on them. The engine's `media keys` thread reads them from the keyboard's collection, with full sharing, and looks at nothing else in it. The keyboard reports a press and a release and nothing between, so the repeats are ours: one step at once, then after 0.4 s every 0.08 s, for 6 s at most, and none after a gap of more than 0.5 s, which means sleep. Steps are 4/64, with option+shift 1/64, as in the hook. A press after the end of the repeats is a new one, in case a release got lost.

- **A press never counts twice.** `Integration::may_read` decides for the thread, the same decision gives the row to the driver in `Rules`, and a keyboard without such a driver does not declare these usages, so nothing is opened. It reads only while the app is on and the PC is not locked.
- **Notebooks**: there Magic Utilities changes the built-in display by itself, so these keys are not read while that display is on (`brightness::built_in_display`, `QueryDisplayConfig`: internal, embedded DisplayPort, embedded UDI or LVDS). With the lid closed and a monitor connected they are ours again. No notebook was tried.
- **The thread closes the keyboard when Windows wants to remove it or change its driver**, within that call, and stays away for 5 s. Otherwise our open file could force a restart of the PC.
- A keyboard that is not ready yet is looked for again 1, 3, 7 and 15 s after each notice, also while another one is open; without any open one it goes on, at last every 30 s.

### 11.3 Which keyboard is connected, and whose top row it is

`devices::look`: list the **present keyboard interfaces** (`GUID_DEVINTERFACE_KEYBOARD`), keep those whose id contains `vid_05ac` (USB), `vid&0001004c` (Bluetooth) or `vid&000205ac` (Bluetooth, older keyboards [B]), and read the drivers that are at work from `DEVPKEY_Device_Stack` of the parent node. Only if that is empty, its `Service` and `LowerFilters`: after an installation that waits for a restart those already name the future ones. Works without administrator rights [M, USB]. `MagicKeyboard` is Magic Utilities, `KeyMagic2` is Apple's, `AppleKeyboardFilter` and `WUDFRd` are others. Any error means `apple: true`. On this PC Magic Utilities is installed and running, and its filter sits on the Apple keyboard [M].

**When it is asked**: at the start, 500 ms after the last `WM_DEVICECHANGE`, after unlock, 500 ms after resume, when a settings window asks for the state, and once a minute. Nobody has measured whether every installation, repair or removal of a driver sends `WM_DEVICECHANGE`; the others are the net below it. Nothing happens unless the answer has changed.

**`driver::Integration` combines the answer with the dropdown "Work with Magic Utilities".** The hook, brightness, battery, tray and settings all ask it, so they cannot disagree.

| Dropdown | Driver on the keyboard | Bare F-keys that are ours (switch off / on) | Win+Tab and Ctrl+Alt+Tab from the driver | `may_read` |
|---|---|---|---|---|
| Automatic | none | all / none | do not exist | no |
| Automatic | Apple's KeyMagic2, or another | F3, F4 / none | do not exist | no |
| Automatic | Magic Utilities | none / none | Task View, Start | yes |
| Magic Utilities | Magic Utilities | none / none | Task View, Start | yes |
| Magic Utilities | anything else | none / none, **and settings says so** | Task View, Start | no |
| Off | Magic Utilities | all / none | Task View, Windows' own list of windows | no |
| Off | anything else | all / none | do not exist | no |

No Apple keyboard: no F-key is ours, whatever is chosen.

- **The switch for standard function keys has no say with Magic Utilities.** The driver decides before we see a key. An F-key that still arrives was pressed with fn, so it stays an F-key. The switch is grey then, in settings and in the tray menu.
- **`may_read`** is the only question for the battery log (11.12) and the media keys (11.2). As soon as it is false both are closed, and a value from the log is dropped.
- **A key that is held keeps what its press got.** A new choice counts from the next key.
- **Magic Utilities chosen, but its driver is missing**: a notification 5 s after it has gone, if a new look then still finds none, because a repair takes the driver away for a moment. A choice in the settings window brings none; the window says the same itself.
- **The trial of Magic Utilities running out cannot be seen**: the driver stays where it is. The line below the dropdown says what to do ("choose Off").
- With Off and the driver still installed, its brightness keys do nothing. The line below the dropdown says so.

Whoever needs more than the keys (battery, media keys) starts from the keyboard interface and takes the collections with the same product and the same container, which is Windows' number for one physical device. Apple's number alone would also find an iPhone. The container is never stored, shown or logged.

Look at keyboard interfaces only, not at Bluetooth nodes: the Apple keyboard's Bluetooth node says "OK" while the keyboard is on USB, and an iPhone paired with this PC has the same vendor number [M].

### 11.4 Apps and windows (`apps.rs`, `desk.rs`)

**Window list.** Visible, not cloaked, and: `WS_EX_APPWINDOW`, or not a tool window or no-activate window and the last visible popup of its root owner. This returned exactly the five real windows out of 244 here [M]. A dialog that opens while the list is read stands for its app and may be missing from the list just taken, so then it is read again (at most three times). Class `Ghost` is replaced through `HungWindowFromGhostWindow` (undocumented; if missing, skip the window). `ApplicationFrameWindow`: the app is the process of its `Windows.UI.Core.CoreWindow` child.

**App identity**: window AppUserModelID, else process AppUserModelID, else program path. All three occur on this PC [M].

**Order**: own most-recently-used list from `EVENT_SYSTEM_FOREGROUND`, started from the current z-order.

**Activation**: restore if minimised; if the window is disabled take its last active popup; `SetForegroundWindow`; if refused, `inject::nudge()` and again. Last resort: flash the taskbar button. Whether the first step is enough right after a swallowed key is [B]; live test 13.

| Action | How |
|---|---|
| **Quit** | `PostMessage(WM_CLOSE)` to every enabled window of the app. A disabled window has a dialog open: bring the dialog forward. Explorer: only its `CabinetWClass` windows. After 300 ms bring a new dialog of the app forward. Never ends a process, never Alt+F4 (which can offer to shut down) |
| **Close** | `WM_CLOSE` to the front window |
| **Minimise** | `WM_SYSCOMMAND, SC_MINIMIZE` if it has a minimise box |
| **Hide** | minimise all windows of the app without activating, remember those that were not minimised (handle and process), bring the next app forward. Choosing the app again restores exactly these. Never `SW_HIDE`: after a crash the windows would be lost |
| **Cycle** | the first press takes a snapshot of the app's windows; walk it until `CycleEnd` |

Do nothing when nothing real is in front (`front() == None`) or the app is protected: the shell and the system hosts listed in `shell.md` 4.1. **Our own Slint windows (Settings, Force Quit, Eject, Shut Down) are ordinary windows**: cmd+W, Q, M and H work there. Only windows of class `pump::CLASS` (panel, overlay, preview with its info panel, indicator) are left out.

### 11.5 App switcher (`switcher.rs`)

- Panel in the centre of the monitor under the pointer, one row of icons, name under the selected one. `WS_EX_NOACTIVATE | TOOLWINDOW | TOPMOST | LAYERED`, drawn with `gdi::Surface` in the look of macOS: frosted glass made from a blurred picture of the screen behind it, own round corners and shadow. If the screen cannot be read, a plain opaque colour. Too many apps: smaller icons down to 48 px, then scroll.
- Appears 120 ms after the first Tab. A quick tap switches without drawing anything.
- First Tab selects the second app. Tab, right: next. shift+Tab, `` ` ``, left: previous. The row wraps, but a held key stops at its end (`Step { repeat: true }`). Q quits, H hides or shows the selected app. Esc cancels. Releasing the last Command key commits. A click commits.
- After a click the engine still believes the panel is open, because Command is still held. So desk treats a `Step` while the panel is closed as `Open`, and ignores a `Commit` then. No other key is needed.
- Commit: bring all windows of the app up without activating them, then activate its newest. If all are minimised, restore the newest.
- Icons load on a worker; a grey tile stands in until then. Icons are cached by `AppKey`.
- Preparing the panel takes about 12 ms for 6 apps and 27 ms for 26, without the picture of the screen; each redraw 0.4 to 1.8 ms [M].

### 11.6 Force Quit (`ui/forcequit.rs`)

Own process with normal rights. List as in the switcher plus "(Not responding)" (`IsHungAppWindow`), refreshed every second, Explorer last with "Relaunch". Return or the button asks once: "Force Quit X? Unsaved changes will be lost." Esc closes the question, then the window. If other listed apps share the process, name them. Keep process handles from the time of listing. Refuse if `IsProcessCritical`, protected, ours, or another session. `TerminateProcess`, then remaining children with the same program path. Apps with administrator rights are shown greyed: "Runs as administrator. Use Task Manager."

The window asks for the focus as soon as it is visible (`come_to_front` in `ui/mod.rs`), and so do Eject, Shut Down and Settings. Windows gives the focus to a new window only while the user works with the program that started it, and the engine has no window. That it works is not proven (section 18).

Relaunch: end the shell's process, wait 3 s for `Shell_TrayWnd`, else start `explorer.exe`, by the rule for foreign programs in 13.3. This process has normal rights, so the new shell does too.

### 11.7 Screenshots (`agent/shot`)

1. `freeze`: `BitBlt` of every monitor in physical pixels, then `targets()`. Then the overlay: one window per monitor, topmost, never activated, showing the frozen picture dimmed. So it can never be in the picture, and open menus stay visible in it. Exception: option+shift+cmd+4 closes an open menu, because Windows sees Option as Alt before the 4 is pressed; the page tells the user to use shift+cmd+4 there.
2. **Area**: crosshair with coordinates; drag shows width x height; the selection stays on the monitor where it began. Space held while dragging moves it, Shift locks a direction, Option resizes from the centre (`geom::Drag`). Read Shift and Option with `GetAsyncKeyState` and ignore each until it has been seen released, because the shortcut itself holds them. Less than 3x3 pixels, Esc or right click cancels.
3. **Window**: Space with the button up switches to picking. The window under the pointer is highlighted. A click takes it through `Windows.Graphics.Capture` `CreateForWindow` with `IsBorderRequired = false`: complete even if covered, rounded corners transparent [M]. No answer within 500 ms or any error: crop the frozen picture. Bounds from `DWMWA_EXTENDED_FRAME_BOUNDS`; `GetWindowRect` is 8 to 9 pixels too large [M]. Skip tool windows that cover 95 % of a monitor (the NVIDIA overlay is one [M]) except the taskbar and the desktop. No shadow.
4. **Save** (no shortcut uses it since 0.1.1): PNG, `Compression::Fast`, sRGB; RGB, or RGBA for windows. Folder `FOLDERID_Screenshots`. Name `Screenshot 2026-12-27 at 1.05.33 PM.png`, ` (2)` and so on if taken. Temporary file, then rename. A failure is always reported.
5. **Copy**: encode first, then open the clipboard (every 10 ms for up to 1 s), set registered format `PNG` and `CF_DIBV5` as plain memory. Windows derives the other bitmap formats [M]. Nothing is written to disk.

**Who owns Space and Esc.** Freezing takes 140 to 190 ms [M], and people press Space at once. So the hook thread itself lends the keyboard to the overlay for 2 s when it asks for an area (9.1). Space and Esc pressed in that time wait in the pipe until `take` returns with the overlay open. After that the agent reports `OverlayActive(true)` every second and main renews `MODES.overlay` for 3 s. `false`, a `Problem`, off, lock or a closed pipe clear it.

**The screen can never stay covered**: the overlay closes itself after 60 s, when the pipe breaks, on lock and on a display change. If the agent's reports stop without a `false`, the keys are free after 3 s, and after 4 s main ends the agent and starts a new one. The same if no report comes within 5 s of the shortcut.

### 11.8 Quick Look (`agent/ql`)

- **Selection** (`select.rs`): one COM thread keeps `IShellWindows`. Match the foreground window, then the active tab (`IShellBrowser::GetWindow` equals the first `ShellTabWindowClass` child), then `IFolderView2::GetSelection`. Desktop: `FindWindowSW(SWC_DESKTOP)`. 3 ms warm, 260 ms cold [M], so do one query at start. **The thread must be a single-threaded apartment that takes messages** (`CoWaitForMultipleHandles`): `GetWindow` is an input-synchronous call, and on a multithreaded apartment it always fails with 0x8001010D [M]. In 0.1.0 this made Quick Look do nothing in every folder, without a word; now the first refusal is logged. **Never create `CLSID_ShellBrowserWindow`**: on this build it fails and leaves hidden windows [M]. Several tabs are untested.
- **Window** (`view.rs`): topmost, `WS_EX_NOACTIVATE`, GDI. Explorer keeps the focus, so the arrow keys move its selection and the preview follows: ask 30 and 120 ms after `SelectionMayHaveMoved`, and every 150 ms while open. Closes when another program comes to the front, and on `CloseAll`: with the hook gone, no key could close it.
- **Two kinds of windows.** Folders and everything that we cannot show get the **card**: a body of 560x208 with the title in the middle, as before 0.1.2, and in this size whatever was shown before it. **Contents** get a large window: at most 90 % of the width and 94 % of the height of the work area, a margin of 6 on the left, on the right and below, where the edges can be gripped too, the name on the left, and on the right only the info icon. A size that the user gives it by hand holds for all contents until the preview is closed, up to the whole work area.
- While open the agent reports `QuickLookOpen(true)` every second, as with the overlay.
- **Sizes** (`pages.rs`, pure; at 100 %). One pixel of a picture is one point, as on a Mac, so a screenshot is 1.25 and 1.5 times as big on the two monitors here as in 0.1.1. Up to 1.1 it stays 1:1, because sharp is better than a little bigger. An SVG gets at least 1024 on its longer side if there is room. A PDF shows its whole first page if that is then at least 0.85 of its real size, where print of 11 pt is still larger than Windows' own of 9 pt, and at most twice as big as real. Otherwise it scrolls: at most a quarter larger than what would fit, or in its real size if it is taller than 2.5 times its width. A picture of that shape, such as a whole web page in one screenshot, scrolls too, as wide as its real size or the window. In a window that the user has resized, the pages are as wide as the body. Text: "Cascadia Mono" 15 in 100 columns, or in up to 200 if no line is longer, because tables and wide code are hard to read with broken lines. The whole window then has, on the main and on the 4K monitor [M]: photo of 4000x3000 1675x1297 and 2550x1962, A4 about 895x1297 and 1360x1962, slides 2228x1297 and 3394x1962, a long text 1177x1297 and 1491x1962, card 700x305 and 840x366.
- **PDFs scroll** through all pages, one below the other, at the scale that suits page 1. The window is as wide as the widest page, but at most 1.55 times as wide as page 1 is high: that is a double page or a table on its side beside an upright page 1. Only what is wider still is made smaller, so that one poster does not shrink all slides. A notch of the wheel is 100, small steps of a touchpad add up, and with Control the wheel does nothing; texts scroll in the same way. Only the visible pages and their neighbours are drawn. These are always kept, others up to 128 MB in all. A page gets at most 96 MB and 16,384 pixels a side; a bigger one is drawn smaller and stretched. One that cannot be drawn is white and says "This page cannot be shown.", but if only its version for a new window size fails, the image that is there stays. Finished pages go to `View::page_drawn`, not through `put`, which would lose the reading place.
- **The reading place stays** when the width, the scale or the monitor changes: the same part of the page or line of the text is at the upper edge. While the mouse holds the window, every step goes back to the place from the moment of the press, or small rounding errors would add up. While an edge is dragged, contents are stretched with the nearest pixel (`image_rough`): 3 to 8 ms instead of 27 to 69 ms on the 4K monitor [M].
- **Pictures with clear parts** (more than 5 % of the pixels): the page behind them is white or #1E1E1E, whichever hides less of what is drawn, on a light and on a dark desktop. Most drawings and logos are black on nothing, and in dark mode nobody could see them.
- **Info icon** (`info.rs`): name (up to three rows, because the title may cut it), kind, size and date, and what the content adds: dimensions, page, lines, length. The panel is a click-through window of its own, because a film covers everything that we draw in the preview, and a small preview would cut it off. It comes 150 ms after the pointer has reached the icon and goes as soon as the pointer leaves. The facts come from a thread of their own, since the kind can take 3 s. They have places of their own (`FACTS`, 16) beside those for reading (`READING`, 16): files on a drive that is gone hold theirs for a long time, and if they shared them, eight such files would block all others.
- **What belongs together changes together.** `newest` is the number of the request, `look` that of the file: the facts belong to the file. Title, facts and content of the next file appear in the same moment (`arrive`), never before. After a change of size the picture is asked for again (`ViewEvent::Again`), but only once for the same room, and if that fails, the good picture stays.
- **Slow files**: for 400 ms (`SLOW_MS`) the old content stays, because most files need less than 100 ms, and a window that changes twice looks restless. The time counts from the first file that the window does not show, not from every arrow key, or somebody who goes on quickly would see the old file all the time. Then comes what there is: the cached thumbnail of a picture, the card of a film, or "Loading…". If the window has shown contents until now, the thumbnail and "Loading…" keep its size; otherwise "Loading…" is a card. A thumbnail is not shown earlier: the size of its original is unknown, and the window would jump. A PDF gets none, it comes together with its first page.
- **Speed** in the release build, on a desktop that is never shown, for a body of 3376x1899, middle and worst [M]: a step of scrolling 5 to 13 and 6 to 18 ms, a step of a dragged edge 14 to 24 and 15 to 26 ms; the slowest is 2 MB of text. From the call that opens the preview to the file in the window: a PDF of 12 pages 57 and 61 ms, a JPEG of 12 megapixels 71 and 112 ms, a text 21 and 22 ms, a web page of 1280x9000 as PNG 278 and 285 ms. Asking Explorer for the selection comes on top.
- **Content**, newest request wins, late answers are dropped:

| File | Shown by |
|---|---|
| PNG, JPEG, GIF (first frame), BMP, TIFF, ICO, WebP, HEIC, AVIF, RAW, JPEG XL | WIC in the decoder. Apply the EXIF orientation |
| SVG | `resvg` in the decoder, no external files |
| PDF | `Windows.Data.Pdf` in one decoder that stays open with the file, drawn without the graphics card (11.9). All pages below each other |
| text, code, Markdown, HTML, JSON, logs | first 2 MB as source text, `text::read`, "Cascadia Mono", no colours. If there is more, the last line says so. RTF gets a card |
| audio, video | `IMFMediaEngine` in the agent. A film gets a large window with a bar below it, sound a card with a bar. What it cannot play gets a card without one |
| everything else, folders, several files | card: thumbnail or icon, name, kind, size, date. "1 of N" |

- A card shows a cached shell thumbnail at once if there is one. Uncached thumbnails run on a worker with a 3 s limit: an SVG took 3.9 s once [M].
- Files that are only in the cloud (`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`) are never opened: card with "Not downloaded".
- PowerToys is installed with Peek on Space enabled, and was not running [M]. Peek does not consume Space, so both previews would open. If its process runs, settings shows a note (`Notes::peek_running`).

### 11.9 Decoder (`decode.rs`)

Files come from anywhere, decoders have bugs, and the agent sits beside an administrator process. So one child per file:
- The parent opens the file read-only and creates a section: a header, and room for the pixels. For a picture that is as much as the window can show, at most 256 MB, but at least 96 MB, because a picture that scrolls is taller; for a PDF 96 MB. The child inherits only these two handles, and for a PDF two events.
- **How the token is made** (`low_rights`): in the installed app, Windows does not let a helper change its own token (13.3), and 0.1.1 asked for that right. No decoder started there, and every picture and PDF was only a small card [M, 17 times in the log]. So our token is opened only for reading and copying, the restricted token is made from it, and only a copy of that one gets the low integrity. The test `helpers_of_an_administrator_can_decode` runs with the measured rights. A decoder that does not start is `DecodeError::NotStarted`, and the card says so.
- Low-integrity token (`TokenIntegrityLevel` S-1-16-4096), job object: kill on close, one process, 2 GB memory, no error dialogs. All decoders ran under such a token and job here [M]. 10 s limit for every answer. 100 to 400 ms per file including start, HEIC the slowest [M, before 0.1.2; newer times in 11.8].
- The parent trusts nothing: it copies the header once, then width and height must be exactly those that it expects (`picture_size`, or what it asked for), and it checks width x height x 4 against the section size with overflow checks.
- **Pictures come in their final size**, so the window only copies pixels. One that is smaller than its place is enlarged here, bicubic, after the conversion to 32 bits, so that pictures with a palette become smooth too. This filter goes a little too far beside an edge, so colours are limited to their alpha afterwards. Shrinking comes before the conversion: a JPEG can then be read in a smaller size.
- **A PDF keeps its decoder** (`Reader`) until the preview shows something else; then the worker ends it, after 500 ms at the latest if no page is being drawn. Two events that only this child inherits say "draw" and "drawn". The first answer is the number of pages (more than 10,000 are cut off) and their sizes; a size that makes no sense becomes A4. The child reads the file into its memory (512 MB at most) and closes it at once, so it can be renamed and deleted. It still runs while we read, so pixels are copied only through raw pointers. If it dies or refuses, the page gets one more try in a new child, unless it was the child's first page or took too long. After 1000 pages a new one starts, because its memory may grow with every page (with text and drawings from 123 MB after 58 pages to 128 MB after 400 [M]). A new child needs the file again: if that was renamed, deleted or written again meanwhile (another length or date), the pages that are still missing cannot be shown. Pages of a new version among old ones would be worse.
- **PDF pages are drawn by the processor** (`IPdfRendererNative` on a WARP device), not with `RenderToStreamAsync`. That one uses the graphics card, and NVIDIA's driver builds its shaders on threads of the lowest priority, in every new child again. While other programs overloaded the PC, pages took more than 10 s and the user would have seen "Loading…" and then an error card. Without load a page takes 54 ms this way and 212 ms the other, and looks the same except for the edges of letters [M, six sample pages]. How fast it is under load is not measured.
- An AppContainer would also block network and file access. It was shown to work [M], needs a registry entry for its profile, and slows HEIC five times. Later.

### 11.10 cmd+comma for special apps

The agent looks at the front window. Explorer: `rundll32.exe shell32.dll,Options_RunDLL 0`. Firefox: its own program with `about:preferences`. Both [B]. Whether the folder options come to the front is open: live test 12. Chromium browsers are left out: their program drops a `chrome://` address from its command line, with one exception that does not help here [D, Chromium's source, `ValidateLaunchUrlWebUnsafe`]. The program path comes from the running process, never from text in a window. Started by the rule for foreign programs in 13.3. If it does not work, nothing happens.

### 11.11 fn: only with a driver

Without a driver, no program on this PC can see fn or Eject: the keyboard collection refuses reading, and Windows' own translation table has no entry for either key [M]. On this model fn is handled by the computer, not by the keyboard [D] https://github.com/torvalds/linux/blob/master/drivers/hid/hid-apple.c .

Ways that exist, all the user's decision, none of them done or downloaded by the app:

| Way | Catch |
|---|---|
| Apple's `KeyMagic2` driver from Boot Camp | lists this exact keyboard. The licence found allows Apple-branded computers only. fn+F3 to F6 reportedly look like the plain keys [R] |
| Magic Utilities | paid. Installed on this PC since 2026-12-27 [M]. It also delivers fn: fn+F1 to F12 arrive as plain F-keys [M]. What Eject and Clear send is chosen in it: the app wants Insert and NumLock (6.10). Its choice "Off" hides them from every program [M] |
| our own user-mode driver | separate project, USB only, needs a certificate the PC trusts |

The app detects such a driver and works with it (11.3). Without one a bare F1 needs the settings switch.

### 11.12 Battery of the keyboard (`battery.rs`)

Runs in the agent, never in the engine: it reads a file of another program. Sources in this order: **the keyboard** (page 0x85 usage 0x65, or page 0x06 usage 0x20 on older ones), found and read through Windows' HID functions; **Windows'** own level of the Bluetooth device; **the newest log of Magic Utilities**. That program's driver hides the first [M], and Windows has no level for this keyboard by USB [M]. **The keyboard itself has never answered yet**, by USB or by Bluetooth: with Magic Utilities it declares no level, so there was nothing to ask.

- **The log** counts only while `may_read` is true **and** the driver sits on the connected keyboard, so left-over files are never shown after an uninstall. It is untrusted: at most the last 256 KB are read, with full sharing, from a file with a strict name in a folder that is no link. A line counts only in one strict form with 0 to 100. The rest of the line holds the keyboard's address and is not looked at.
- **The way of a value**: gauge thread, `AgentMsg::Battery`, `ToEngine::Battery`, `Main::level`, then the tray (tooltip, first line of the menu) and `State::battery` for the settings window. The other way, `FromEngine::Battery { log }` tells the agent whether the log may be used, and makes it read at once. The engine refuses a value from the log that was still on its way when `may_read` ended, and every value without an Apple keyboard. When the agent is gone, the value goes too.
- **Age.** A value from the log always shows its time, even after a minute, and disappears after 24 hours. The keyboard's own value shows its time after 35 minutes, or 10 while charging. Tooltip and settings renew their text every minute. All texts come from `battery::phrase`: "86%", "86%, charging", "100% yesterday at 3:52 PM".
- **When it is read**:

| Situation | Next reading |
|---|---|
| By USB | 5 minutes |
| By Bluetooth, the keyboard itself was asked and answered | 30 minutes |
| By Bluetooth, only Windows and the log were asked | 5 minutes |
| It has a level but does not say it | 1, 2, 4, 8, 16 minutes, then the normal interval. About 20 questions in 8 hours by Bluetooth |
| A part of an Apple keyboard came or went | 2 s after the last notice, 10 s after the first at the latest. Mice and trackpads do not count |
| Windows wanted to remove the keyboard or change its driver during a question | closed at once, then 5 s |
| Nobody has used the PC since the last reading | none, so a sleeping keyboard is left alone |

- **Low battery**: at 10 %, once until 20 % is reached. Only for what the keyboard has just said itself, not while charging, not while `MagicKeyboardUtilities.exe` runs, which warns by itself. An empty file `%LOCALAPPDATA%\MacButWindows\keyboard-battery-low` keeps a restart from repeating it, and is removed once 20 % is reached. No uninstaller touches that folder, so the empty file can stay behind there, like the logs.
- With the dropdown on Off and the driver still installed there is no level by USB: the driver hides the keyboard's own answer, and its log is not opened.

### 11.13 Eject key (`pc.rs`, `ui/eject.rs`, `ui/power.rs`)

Which key is Eject, and when it counts: 6.10.

| Press | `Cmd` | Done by |
|---|---|---|
| Eject | `EjectDrives` | engine: `start_helper(Eject)` |
| ctrl+Eject | `PowerDialog` | engine: `start_helper(Power)` |
| ctrl+shift+Eject | `DisplaysOff` | agent: `pc::displays_off` |
| option+cmd+Eject | `Sleep` | agent: `pc::sleep` |

Everything that ejects, sleeps, restarts or shuts down goes through the trait `Pc`. The real calls are only in `pc/real.rs`, which is not part of a test program; a test scans all sources for them. No program can ask the engine for any of it through the pipe.

**Eject window.** Two workers look every second: one for USB drives, one for discs, because a bad disc can hold Windows up for a minute. Each opens only volumes of its own sort: `QueryDosDeviceW` tells which are discs without asking the drive. A drive is offered only if its way up the device tree goes over a USB device to real hardware. All disks and volumes of one USB device are one entry, except the cards in a card reader. If one of them holds Windows, a page file or the start partition, belongs to a storage pool or does not answer, the whole device is left out. If Windows does not say where its page files are, no USB drive is offered, and the window points to "Safely Remove Hardware". Not listed either: disks connected by Thunderbolt or eSATA, and card slots that are not connected by USB.

Before ejecting, the worker looks again, closes its handles and asks up to three times, half a second apart. "Not connected any more" is said only if the device is gone. Drives: `CM_Request_Device_EjectW`. Discs, cards and devices with several removable drives: lock and dismount all volumes, then eject every medium. Each worker does one job at a time. After 30 s without an answer the window warns; it cannot stop Windows. Without a drive it closes after 2.5 s, after the last one was ejected after 5 s.

**Card readers.** Windows does not say what is a reader, so names such as "card", "SD" or "reader" decide, and whether it is built in. Only the card is ejected, the reader stays. With two cards in it the window says not to unplug it yet. A device with several removable drives and no such name (music player, phone, some readers) is one entry, and everything in it is ejected together. A reader with one slot and no such name counts as a stick: ejecting switches it off until it is plugged in again.

**What Return ejects.** The choice is the drive's `id`, not its place in the list. The first drive is chosen once. If the chosen one was ejected or is gone, nothing is chosen. A double-click counts only if both clicks met the same drive. When drives appear in an empty list, nothing is ejected until the user pauses: 400 ms have passed, and for 300 ms no key was held and none has reached the window (`Settling` in `ui/mod.rs`, also for the dialog below). A key that Windows believes to be held for ever counts for 3 s only. The reason: the Eject key lies right above the key that deletes, and who hits it by mistake types on.

**Shut Down dialog.** Return shuts down, R restarts, S sleeps, Esc cancels. Nothing but Cancel counts until the user pauses (see above); repeats of held keys and keys together with ctrl, option or cmd never count, also when a button has the focus. `InitiateShutdownW` without the flags for force, so programs can ask about unsaved work. It is a full shutdown, not Windows' "fast startup", and waiting updates are not installed. While somebody else is signed in Windows refuses, and the dialog says so. Sleep comes after the window is gone; on a PC with Modern Standby it means displays off.

**Displays off and sleep** wait until no key was held for 150 ms, 2 s at most, because letting go of a key would wake the PC again. Windows does not know the keys that our hook hides. The key engine sends both commands only when Command and Eject are up (6.10), so the agent passes `|| false` for `hidden`. These 150 ms are for keys of other keyboards and for the last release itself.

---

## 12. Tray, settings, configuration

### 12.1 Tray

- Left click or Enter toggles. Right click: the battery level of the keyboard (grey, only if it is known), On (check), Use F1, F2, etc. as standard function keys (check; grey and without a check while Magic Utilities decides, 11.3), Settings..., Quit. Tooltip "MacButWindows: on" or "off", and in a second line "Keyboard battery: 86%".
- The icon is drawn at run time from the command glyph; off is crossed out, so the state does not depend on colour. White or black after the taskbar theme.
- `Shell_NotifyIconW` version 4 with `NIF_SHOWTIP`, without `NIF_GUID`. On `TaskbarCreated`: delete, add, set version. The engine is elevated, so allow that message with `ChangeWindowMessageFilterEx`.
- Windows 11 puts new icons in the overflow, and no supported call changes that [D] https://devblogs.microsoft.com/oldnewthing/20250929-00/?p=111637 . The first-run page asks the user to drag it out once. Before that the switch takes two clicks.

### 12.2 Settings window (Slint, `ui/settings.slint`)

Changes apply at once; there is no Save button. The window sends the whole `Config`; the engine checks, applies, saves, and answers with `State`. If the pipe closes, the window shows "MacButWindows is not running" with a Start button and tries again for 15 s.

| Page | Content |
|---|---|
| **General** | On/off. "Start at login as administrator" (one UAC prompt; without it: "Shortcuts do not work in apps that run as administrator"). On/off shortcut with Record. First run only: "Drag the icon next to the clock so that one click is enough". `State.notes` in words, also "Your changes will be lost when the app restarts" for `not_saved` |
| **Keyboard** | "Work with Magic Utilities": Automatic / Magic Utilities / Off, with a line that says what is the case now (`Integration::in_words`). While its driver is there, also with the dropdown on Off: "Set Eject to Insert and Clear to NumLock there", because Off hides a key from every program. "Use F1, F2, etc. as standard function keys", grey with the reason while Magic Utilities decides. Option characters: both keys / left only / off. Text navigation. cmd+click and cmd+scroll. "Insert acts as Eject", with what the four shortcuts do and that every other Insert key does the same; grey with the reason while Eject cannot arrive (`Integration::why_no_eject`). "Keyboard battery", only with an Apple keyboard, its text is renewed every minute. A line about fn and Eject without a driver, the number pad and Num Lock. At its normal size the window does not show the whole page, so it scrolls |
| **Explorer** | Finder keys. Quick Look |
| **Screenshots** | On/off, the six shortcuts, "Open folder" |
| **Shortcuts** | read-only list from `rules::HELP`, below it `rules::LIMITS`. Lines for other programs' files can be copied |
| **About** | version, `AboutSlint`, licences, "Open log folder", "To uninstall, use Windows' list of installed apps" |

Use "Segoe UI Symbol" for modifier glyphs; the other Windows fonts lack them [M]. Every control needs a name for screen readers.

**The dropdown.** Slint's own `ComboBox` applies a choice at every arrow key and at every turn of the wheel while it has the focus. Here each choice acts at once, so that would switch the driver on the way. `Dropdown` in `look.slint` sends only for a click on a row, or Return or Space on the marked row, and only if that row is not the choice already. Esc, a click elsewhere, the wheel, the pointer and the arrow keys send nothing. The key that opened the list does not choose while it is still held.

**Recording**: `RecordChord` sets `MODES.recording` for 10 s and `MODES.recorder` to the asking process. It counts only while a window of that process is in front, checked at every key, so a click into another program ends it. It ends with a chord that `Config::check` accepts, Esc, `CancelRecord`, a closed pipe or after 10 s, and returns that one chord only. So the pipe is no key logger. Record is greyed while the app is off, because there is no hook then. A chord that is refused shows: "Use at least two of cmd, ctrl and option, and one that is not taken." The Mission Control and Launchpad keys of Magic Utilities are refused in the same way, because they send Tab (6.8).

A refused chord is answered with `Rejected(UnsafeToggle)` and the recording goes on; `Recorded(None)` means that it ended without a chord. `CancelRecord` gets no answer, because a late one could end the next recording.

**Start at login off.** `GetState` and `DisableStartAtLogin` are always answered with a `State`, after at most 4 s. If that still says `start_at_login`, the window says that it could not be switched off, and without administrator rights also why.

**A failed installation.** The installer has ended the running copy by then. If nobody answers any more, the window starts the program again as it was.

**Its own file was renamed** by an update or by uninstalling while the window was open. Start then takes `MacButWindows.exe` in the same folder. If there is none, it says that MacButWindows was uninstalled.

**A newer version is running** (`WrongBuild` with a larger number): this window is a leftover of an update. It says so and offers only to close. In 0.1.1 it offered to go back to the older version.

**An older version is running** (`WrongBuild`): the window shows only "Version x is running. Replace it with version y?" Yes: if the running copy is the installed one, `install::ask_to_install()`; otherwise send `Quit`, wait for the guard to end, and start itself without arguments.

**One window each.** A second Settings, Force Quit, Eject or Shut Down process brings the first to the front and exits (`launch::Claim`, one name per role). If the first belongs to another copy of the app, for example to the version before an update, it is closed instead and the new one opens (`take_over`).

### 12.3 File

`%APPDATA%\MacButWindows\config.toml`, path from the desktop user's token.

```toml
schema = 1
top_row = "media"            # "function"
driver_integration = "auto"  # "magic_utilities", "off"
option_chars = "both"        # "left", "off"
text_navigation = true
command_mouse = true
finder_keys = true
quick_look = true
screenshots = true
insert_is_eject = true
toggle = "ctrl+option+cmd+esc"
welcomed = false
```

The engine may run as administrator and any program can edit this file, so it holds only closed choices: no paths, programs or text to type, and nothing that weakens Windows. Missing keys use defaults, unknown keys are ignored, **a value that is not allowed falls back to its default and costs nothing else**. Not readable as TOML: renamed to `config.bad.toml`, defaults, a note. Newer schema: defaults, the file is left alone, saving is off, a note. Saved by temporary file and rename; 500 saves gave no torn read [M].

`toggle` needs a key with a name and two of cmd, ctrl and option (or F13 to F24), and must neither be in the shortcut table nor contain Tab: while the app is off this shortcut is taken from every program. A test runs all 256 keys with all modifiers: what `check` accepts reads back the same [M].

"Off" is not stored: after sign-in the app is on. The window says so while it is off. It survives an engine restart through `Shared`.

---

## 13. Installation and security

### 13.1 Start

- `MacButWindows.exe` without arguments: if a guard already runs (mutex `Local\MacButWindows.guard`; access denied counts as "exists"), start the settings window and exit. If this is the installed copy, the task is `Ready` and we are not elevated: `task::run_now()` and exit, so a double click gives the administrator version without a prompt. The same if the task belongs to the installed copy and we are another one, usually a newer version: the installed one is started, and our settings window asks whether to replace it. Without that, the new version ran beside the installed one, with normal rights and only until the next login. Otherwise become the guard.
- Without installation everything works except in windows of administrator programs.

### 13.2 `--install` and `--uninstall`

A task with administrator rights must never point to a file that normal programs can replace. Both roles start themselves again with "runas" if they lack administrator rights, wait, and pass the exit code on.

**Install, also used to update:**
1. Target: `FOLDERID_ProgramFiles\MacButWindows`. If the folder exists, its owner must be Administrators, SYSTEM or TrustedInstaller, and it must not be a link.
2. Copy, **unless the own program already is the target file**, which happens when start at login is switched off and on again. Open the own program file (`launch::own_exe`) for reading, sharing reading only, then ask for the path again; stop if it changed. While that handle is open, nobody can rename, delete or replace the file or rename its folder [M]. Copy **from the handle** to `MacButWindows.exe.new`, flush. The path alone proves nothing: through a hard link another file can get the name of the running program, and Windows still reports that name [M]. So `launch::hold_own_exe` also asks Windows whether this file is the one we run from.
3. `Hello` and `Quit` through the pipe, then wait up to 5 s for the guard's mutex. If it stays: a message, nothing changed.
4. If there is a `.new` file: rename an existing target aside to `MacButWindows.<random>.old`, move the new file into place, and give the old one to `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)`. A running program cannot be replaced (error 5) but can be renamed [M], and a settings window may still run from it.
5. `task::register`, Start menu shortcut, entry in Windows' list of installed apps (`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MacButWindows`: name, version, icon, size, `UninstallString` with `--uninstall`), `task::run_now()`. Exit code 0.

UAC refused: nothing changed, the switch jumps back.

**Uninstall:** `Quit`, remove task, Start menu shortcut and list entry. Rename the running file to `MacButWindows.<random>.old`, delete what an installation that was cut off may have left (`MacButWindows.<random>.old`), then register that file and after it the folder for deletion at the next restart. The random name matters: Windows stores the path, and would delete a copy installed again before the restart [D] https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw . The folder is removed only if it is empty [D, same page]. The settings file stays. `DisableStartAtLogin` over the pipe removes only the task.

Task `\MacButWindows\Start`, checked with Windows' validator [M]:

```xml
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts MacButWindows at sign-in with administrator rights.</Description><URI>\MacButWindows\Start</URI></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{SID}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{SID}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate><StartWhenAvailable>false</StartWhenAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled><Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>C:\Program Files\MacButWindows\MacButWindows.exe</Command><Arguments>--task</Arguments></Exec></Actions>
</Task>
```

Security descriptor `D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;{SID})`: the user may start it, not change it. The defaults would hurt: priority 7, a 72 hour limit, battery rules [M]. `Parallel`, because after three crashes the old guard is still there with its message box; with `IgnoreNew` Windows would then start no new one [D]. The guard's mutex prevents two copies.

### 13.3 Rules for all processes

- **The elevated processes start no program except through `start_helper`**, which knows five helpers (`launch::Helper`) and always uses Explorer as parent, so the child has normal rights. If Explorer is not running, wait; never start directly.
- **A helper's token belongs to the administrators** when an elevated process has started it, even though it carries only the user's normal rights. The user's own programs may then read, copy and use it, but not change it [M: `TOKEN_ADJUST_DEFAULT` and `WRITE_DAC` refused with error 5]. The decoder and the right to shut down the PC (`may_shut_down`) need such changes. So `spawn` starts a helper suspended, gives the user the rights that he has on every other program's token (`give_token`), and lets it run. That this works from an elevated engine is not measured yet: live test 19.
- File access of the engine only inside `DesktopUser::as_user`, on the store thread. Otherwise a link in a user folder could redirect an administrator's write.
- Never read PATH, TEMP, APPDATA or WINDIR from the environment. Known folders and `GetSystemDirectoryW` only.
- **Windows' own code in our process does read them.** Many WinRT classes are registered as `%SystemRoot%\System32\...`, and any program of the user can set `SystemRoot` for all programs that start later. With a wrong one, loading an icon took a DLL from the wrong folder [M, with normal rights]. So guard, engine and installer first set `SystemRoot`, `windir` and `SystemDrive` to what `GetSystemWindowsDirectoryW` says (`harden_process(true)`). The engine inherits them from the guard; helpers get the user's own.
- A guard with administrator rights starts the engine only from the very file that it runs from itself, and holds that file meanwhile (`hold_own_exe`). Otherwise a copy that was started as administrator from the Downloads folder could start another program that was put in its place.
- The elevated processes parse no user files except the size-limited settings file. **Two exceptions**, both through Windows' own functions: the icons in the app switcher and the name of a program (`FileDescription`) come from the files of running programs. The icons do not fit through the pipe (16 KB a line), so loading them in the agent would need another channel. Magic Utilities' log is read in the agent, and only while the engine allows it (11.12).
- `harden_process` in every role: `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`, `SetErrorMode`, and `WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP)` because crash reports could contain typed text.
- **`SetProcessMitigationPolicy(ProcessRedirectionTrustPolicy)` only in guard, engine and installer** (`trusted: true`). With it a process can no longer read, write or list anything through a folder junction made by a normal user (error 448), and children and grandchildren inherit it [M]. In the agent it would break Quick Look and screenshots for such folders, and a relaunched Explorer would pass it on to every program until sign-out. A child started with Explorer as parent does not get it [M].
- **Foreign programs** (`explorer.exe`, `rundll32.exe`, browsers) are started only by the agent, Force Quit and the settings window ("Open folder", "Open log folder": `explorer.exe` with a known folder), by full path, with `CREATE_DEFAULT_ERROR_MODE`, or they would inherit our "no error boxes" setting [M].

- **COM objects must not outlive COM on their thread.** `task::state` kept a task after its `Scheduler` had ended COM; Windows had unloaded `taskschd.dll`, and the next call ended the engine with 0xC0000005 when the settings window asked whether the start at login is on [M]. `Task<'_>` now borrows its `Scheduler`, so the compiler refuses this; its empty `Drop` makes that hold for the release as well.
- **COM and WinRT.** The `windows` crate keeps pointers into the DLLs of WinRT classes. When the last COM thread of a process ends COM, Windows unloads these DLLs, and the next use crashes: seen in tests with window pictures [M]. So a process that uses WinRT calls `CoIncrementMTAUsage` once before and never gives it back (agent: `capture.rs`). The decoder never ends COM: it has one file, and then its process ends.

### 13.4 Pipe

`\\.\pipe\MacButWindows.<session>`, descriptor `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;{SID})S:(ML;;NW;;;ME)`, `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, `FILE_FLAG_OVERLAPPED`, one JSON object per line, 16 KB at most. The mask lets the user read and write but not create instances [M]. If the first-instance flag fails, someone else owns the name: exit with `STARTED_ELSEWHERE`. The guard's mutex already rules out a second copy, so it is an engine that Windows could not end yet or another program. It counts as a crash: tried again, and after the third time the user gets the message.

With this descriptor an engine with normal rights could not create its own second to eighth instance (error 5 [M]). So it creates all eight first, with `0x12019f` for the user, and then sets the descriptor above for all of them. A stranger who adds an instance in between takes one of the eight places, and the engine's own start fails. An engine with administrator rights uses the descriptor above from the beginning.

Any program of the user can connect. So:
- **No message may give more power than such a program already has**: no starting, no killing, no typing, no paths, no key stream, no Windows policy.
- Agent messages count only from the process the engine started (`GetNamedPipeClientProcessId`), so also the battery level and its warning. The level is shown and changes nothing.
- At most 8 connections; `Hello` within 2 s; a bad or long line, or 64 unread answers, closes the connection; one event per connection in main's mailbox (2.3).
- `Hello` from another build gets `WrongBuild`, and after that only `Quit` is accepted. These three never change their shape.

### 13.5 Administrator protection

If this Windows feature is switched on, elevated programs run under a hidden second account and the logon task may not work [D] https://learn.microsoft.com/en-us/windows/security/application-security/application-control/administrator-protection/ . It is off here [M]. All paths come from Explorer's token, so nothing lands in the wrong profile. Nothing else is prepared for it.

### 13.6 Smart App Control

It is in **evaluation** on this PC [M]. Windows reports 2027-02-08 as its expiration date [M, `Get-MpComputerStatus`], which we take as the end of the evaluation [B]. In evaluation nothing is blocked. If Windows then switches it on, unsigned programs that Microsoft does not know cannot start [D] https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview , and there is no exception for a single app [D] https://support.microsoft.com/en-us/windows/smart-app-control-frequently-asked-questions-285ea03d-fa88-4d56-882e-6698afdb7003 . Windows may also switch it off by itself for people who develop software. Which way it goes here is unknown, and a successful installation today proves nothing. The app cannot warn about it: it would not start. So the user decides before installing (question 5). We change nothing ourselves.

---

## 14. Failure, recovery, logging

### 14.1 Who repairs what

| Failure | What the user sees | Repair |
|---|---|---|
| Engine crashes or is ended | plain Windows keyboard at once: the hook ends with its process | guard: `release_modifiers`, restart within about 50 ms [M, drill without a hook], same on/off state |
| Hook thread hangs | keys lag up to 1 s each | beat older than 1.5 s on two checks (and not 0): guard ends the engine, as above |
| Main thread hangs | tray does not react | shortcut still works (9.4). Main beat older than 10 s twice: restart |
| Three abnormal exits in 60 s | plain Windows keyboard, one message box: "MacButWindows stopped after repeated errors. Your keyboard works normally." | guard gives up |
| Guard is ended | nothing | engine watches the guard's process and exits |
| Engine hangs or crashes after Quit | nothing | `Shared::leaving` is set: the guard no longer expects the hook's beat, ends the engine if its main thread is silent for 10 s, and starts no new one |
| Agent crashes or hangs | overlay or preview vanishes, at the latest after 3 s | main clears `MODES`, ends and restarts it, at most 3 times in 60 s, then Space goes back to Windows, the screenshot shortcuts do nothing, and a tray message says so. When the engine is gone, the agent leaves 2 s later, so that a last screenshot is still copied |
| Pipe breaks | same as above | |
| Windows dropped the hook | plain Windows shortcuts, for at most a minute | reinstall every 60 s (9.2) |
| UAC, lock, sleep, administrator window | keys pressed there are missed | `resync` (9.2) |
| Explorer restarts | tray icon gone for a moment | `TaskbarCreated` |
| Settings file unreadable or not saved | defaults, or changes lost at the next start | note |
| Magic Utilities is installed, removed or repaired while the app runs | the top row and the battery level change their source, or the level is unknown for a moment | Windows' notice, and once a minute `devices::look` (11.3) |
| The keyboard does not say its battery level | the last level, with its time after 35 minutes | asked again after 1, 2, 4 ... minutes |
| The release of a brightness key is lost (Magic Utilities) | brightness runs on, for 6 s at most | ends by itself, and the next press counts |
| Windows drops the mouse hook | clicks with cmd are plain clicks | the next press of Command installs a new one |
| A drive hangs while it is ejected | after 30 s: "does not answer. Do not unplug it" | none: Windows cannot be told to stop. The window can be closed |

After a crash nothing of ours can be held down: Command was never shown to Windows, and every batch was balanced. `release_modifiers` is a second safety net.

Inside the engine: `panic = "abort"`; the panic hook stores line and file name in `Shared` without allocating, never the message, and exits with `exit::PANIC`. The log thread would be too late for that. **The guard writes it to `guard.log`** with the exit code and the reason for the restart. Exit codes: 0 stop, 10 restart now, anything else is a crash, also 11 (the pipe's name is taken).

### 14.2 Log

`%LOCALAPPDATA%\MacButWindows\logs\{engine,agent,ui,guard,install}.log`, 1 MB, two old files. A thread of its own writes, so the last lines need `log::flush` before the process ends: `main.rs` does that for every role that returns. `log::note` takes a fixed text and a number, so no window title and no path can get in. A number could still be a key code. Therefore the files that see keys or the keyboard's reports (`hook.rs`, `inject.rs`, `focus.rs`, `consumer.rs`, `hid.rs`) may not log at all, and `tests/no_key_log.rs` fails if they do; `mbw-core` cannot reach the log. `Vk` prints as `Vk(..)`. Main writes the hook thread's counters every hour and when a limit was broken.

Log: start, stop, version, elevated, on/off, settings applied, errors by name with Windows' code, and which source the battery level comes from, never a number of the device. Never set a global logger for other crates.

### 14.3 Rules for all code

- No `unwrap` or `expect` on anything that comes from Windows, a file or the pipe. In the callback nothing may panic, and in no window procedure either: a panic cannot leave it and ends the process, in tests too. So test handlers send with `let _ =`.
- Every wait has a time limit, except where a thread is there only to wait, for its next work (`select`) or for the end of another process. The decoder of an open PDF waits in that way for the next page; its job ends it together with the agent.
- Coordinates are physical pixels, `i32`, and can be negative. Ask `monitors` each time.
- A window handle may be stale at any moment. Check the process id before acting on a remembered one.
- User-visible text is plain English, says what to do, and has no error codes.
- `unsafe` is for Windows calls and nothing else. `mbw-core` forbids it. In `mbw-app` the compiler refuses it (`main.rs`), except in files that begin with `#![allow(unsafe_code)]`. These may: `guard`, `decode`, `engine/{mod,tray,desk}`, `agent/appsettings`, `agent/shot/{capture,overlay,save,clip}`, `agent/ql/{select,view,media}`, `pc/real`, `ui/{mod,forcequit,drives}`. All others, so also `switcher`, `osd`, `install`, `pc`, `agent/mod`, `shot/mod`, `ql/{mod,text,pages,info}` and `ui/{settings,eject,power}`, use the safe functions of `mbw-win`; only their test modules may allow it for themselves. In every file, look first whether `pump`, `gdi`, `launch` or `apps` already has a safe function for it.
- **Two copies of the workspace never share a target folder.** Cargo gives the test programs of both the same name and compares only the times of the source files, so a test run can start the other copy's program. That has happened here [M].

---

## 15. Automatic tests

None of these may install a hook, send input, lock, eject, sleep, shut down, write to the registry, or touch a window it did not create. After the last review and the check of its fixes (2026-12-27): 589 passed, 0 failed, 19 ignored by their owners, no warnings, clippy without a remark. With the new Quick Look (0.1.2, 2026-12-28): 650 passed, 0 failed, 30 ignored, clippy without a remark. In the release build, where the tests of the Slint windows are left out, the tests ran before that review: 507 passed, 0 failed. The program was 11.3 MB then [M].

| What | How | State |
|---|---|---|
| Engine | tables in a small key language; three property tests, 20,000 cases per run, 400,000 before a release; on/off shortcut with the hook coming and going; a driver's chords in every app and place, held, recorded, next to a quick hand; clicks that slip and drags; Eject with every set of modifiers in every app, released in any order; Clear and the number pad with a model of Num Lock and of the false Shift events | done, 50 tests |
| Whose top row (`driver.rs`) | every dropdown choice with every driver, switch and keyboard: F-keys, chords, `may_read`, words; every change from each of 48 states to each other with keys and the mouse button held | done |
| Shortcut table | every key with every modifier in every app and place: Command never leaks a key; never Shift+Delete, Alt+F4, an unknown Win shortcut; never Ctrl+D in Explorer, a dialog, Claude, a mail program or any list; select-then-delete only in classic edit boxes and unknown places; never a control letter in a terminal except Ctrl+U and Ctrl+W (mintty); cmd+W always closes something; every line of the Shortcuts page does something | done |
| Shortcut to effect | our own shortcuts pressed in the real engine with the real table, in five kinds of program: each `Cmd` arrives where the work is done (desk, brightness, agent, lock, Force Quit, Eject, Shut Down, on/off) | done |
| Main thread | pretend world and clock: routing, on/off, start, agent, settings, pipe rules, recording, lock and sleep, tray; driver and dropdown reach the hook, the media keys, the agent and the tray; the level of the battery; looks at the keyboard after unlock, resume and once a minute | done, 54 tests and 11 for the tray. 38 of 38 planted faults caught before the last merge, and 5 of 5 in the lines the merge added |
| Apps, window commands, switcher | our own windows and child processes on desktops that are never shown; the focus is pretended | done, 14 + 22 + 13 tests |
| Mutation check | plant one fault, the tests must fail. 28 of 28 caught at first, 71 of 71 when chords and clicks came; at the last review 24 of the fixes were taken out again, and a test failed for each, and so for 7 repairs after it; repeat after changing the engine | done by hand |
| Settings, names, geometry, proto, keys | unit tests | done |
| `inject::inputs` | flags and scan codes of every extended key, characters | done |
| Hook thread | its decisions against a pretend Windows: UAC, administrator windows, dropped hook, slow callback, switching while keys are held; the mouse hook comes and goes with Command; both hook functions called with events of our own; 20,000 random runs each time, 580,000 once (before the Eject and Clear keys); a thread that stands still while keys go past a hook that stays | done, 35 tests |
| Battery level, brightness keys (`battery.rs`, `consumer.rs`, `hid.rs`) | pretend device, clock and log; reports taken apart by Windows' own functions from a rebuilt description of the collection; limits, cancelling, closing when Windows wants the device; repeats and lost releases. This PC's keyboard is only read. **No real keyboard has ever answered the question for its level**: with Magic Utilities this one declares none | done, 19 + 14 + 10 tests. 61 faults planted before the review and 39 after it, 11 of those in the app, all caught in the end |
| Brightness, indicator, drawing | pretend monitors; the real windows on a desktop that is never shown | done |
| Pump | mail order, quit, timers, a flood of mail does not stop timers or quitting, a message to a thread that is leaving | done, 4 tests |
| `Until` | runs out by itself | done |
| Questions for a click (`focus.rs`) | rights, distance and drag compared with Windows' own answers | done |
| No key can be logged | source scan | done |
| `guard::next`, `brightness::step` | pure functions, tables | done |
| `text::read`, `capture::hit` | pure functions, tables | done |
| Pipe | own pipe name; long line, bad JSON, silent client, slow reader, flood from 8 clients, write while the other thread reads, client vanishes, `Hello` from another build | done |
| Store | temporary folder: damaged, newer, too big, torn-read loop | done |
| Install | temporary folder with a running copy: replace, replace again, own file is the target; the file cannot be swapped while the handle is open; another file under our name is refused | done |
| Redirection | a helper-role process reads a file through a user's junction | done |
| Task | `validate` only; every change to the definition is noticed | done |
| Clipboard | private window station (`CreateWindowStationW`); the user's clipboard stays untouched [M, method] | done |
| Decoder | good, cut-off, huge-dimension and wrong-extension samples; a child that sleeps, crashes, takes too much memory, lies in the header, writes a file or starts a program; small pictures enlarged; PDF pages in any order; a decoder that stays open: dies, stalls, lies, answers unasked, refuses its second page; the file can be renamed and deleted meanwhile; nothing is left behind; a file that was written again is not mixed with its old pages; pictures taller than the room; no PDF page waits for threads of the lowest priority | done, 28 tests. No sample for AVIF, WebP, RAW, JPEG XL |
| Screenshots | overlay on a desktop that is never shown; window pictures of our own off-screen windows; files in a temporary folder | done. 20 of 20 planted faults caught |
| Quick Look | the whole preview on a desktop that is never shown, with a pretend selection and pointer; sizes on both monitors, dragging to the other one; reading place, wheel, scroll bar; slow files, also when the user goes on faster than they load, late answers and late facts; another scale on one monitor; pictures that scroll and pictures with clear parts; info panel; what is left after closing; a folder view of our own; a silent sound and a film | done. 18 of 20 planted faults caught; for one more a check was added, the last only draws a page twice. After the review 21 of 21 others. With only one monitor connected, `dragged_to_another_monitor` checks nothing |
| Sizes and pages (`pages.rs`) | tables for five screens, overflow with 10,000 pages, order of drawing, memory, pages wider than the first, strips | done, 13 tests |
| Preview drawing | light and dark, compared with a stored picture (`ql/testdata/preview.png`, written by the ignored test `store_the_drawings`). That folders look as before: 84 cards of the old code compared with the new one, every pixel (`store_the_cards`, `cards_are_exactly_as_stored`, both ignored, folder in `MBW_QL_CARDS`) | done |
| Settings, Force Quit | the real windows in memory: every switch sends the right `Config`, names for screen readers, keyboard only, recording, reconnecting, the dropdown, the battery text over hours; only child processes of the test are ended | done, 36 and 21 tests. Debug builds only, because Slint keeps element names only there (`build.rs`) |
| Eject, Shut Down | the real windows in memory with a pretend PC (trait `Pc`): what Return and the buttons do and when they count, words, drives that hang. A source scan keeps the real calls in `pc/real.rs`, which is not compiled into tests, so **ejecting, sleep, displays off, restart and shutdown are only compiled** | done, 20 + 10 + 12 tests, 6 for `pc.rs` |
| Guard | a child test program that exits, panics, hangs, aborts, and leaves slowly or hangs after Quit | done |

Ignored tests are roles that other tests start, timings, and `pictures_of_...` and `look`, which draw the windows into a folder for a person to look at (Quick Look: an existing folder in `MBW_PICTURES`). The timings of Quick Look, `speed` and `how_long_opening_takes`, need `--release` and a quiet PC. A test that depends on another program's speed waits for the result, not for a time.

`apps::list`, `monitors::all`, `devices::look`, `built_in_display`, `battery::read`, `consumer::declared`, looking for drives, reading brightness and `select::ask` only read and may run on the user's PC.

---

## 16. Live tests with the user

Only with the user's go-ahead. The numbers are only names, because other sections refer to them; **the order is that of the four stages**.

| Stage | Tests |
|---|---|
| **A. The example `live`** | 1 with Magic Utilities running, and again with it closed; the first part of 2; 3; 4 |
| **B. First start of the whole app**, with normal rights | 56, then the second part of 2. Only when all of it is right, go on |
| **C. With Magic Utilities**, as it is installed now | 5 to 14 without the media row, 16 to 18, 20 to 23, 25 to 27, 29, 32, 34, 35. Then 49, and after it 36 to 42, 44, 47, 43, 45, 46, 48, 50 to 55. Then 19 |
| **D. Without Magic Utilities** | the first half of 24 and of 30, then 15, the media row of 14, 28, 31, 33. Then the second half of 24 and 30 |

**Before stage A. Save your work**: test 4 locks the PC, and cmd+W closes a tab in a browser. Open an empty test document in Notepad. The second, ordinary keyboard is plugged in. Build before the test; while a live test runs, no build runs, because it would slow down the keys and spoil what test 1 measures. The programs are `live.exe`, `fnwatch.exe` and `battery.exe` in `target\release\examples` (`cargo build --release -p mbw-win --examples`), and they must be newer than the last change in `crates`. Start them from an open PowerShell window: after a double click the window closes with the result in it. Then click into the test document. One run of `live.exe` lasts about a minute, so start it again for each of the tests 1 to 4, and for each half of a longer one.

**Before stage B. Save and close all real work, use only test documents, and keep this list readable on another device.** Many tests close windows, lock the PC, let it sleep, sign out or restart, and the session that guides them can end with it. **Start at login stays off until 19**, so a restart always gives the plain keyboard. A second build with a higher version, for 19, is made before the stage and not during it.

**How the user gets the keyboard back:**

- In stage A the process is `live.exe`, and there is no tray icon. It ends by itself after about a minute. Sooner: ctrl+option+cmd+Esc, close its console window with the mouse, or end `live.exe` in Task Manager. Ctrl+C in its window works too, unless text is selected there.
- From stage B on: click on the icon, ctrl+option+cmd+Esc, **Quit** in the menu of the icon, or end **every** `MacButWindows.exe` in Task Manager. If only one is ended, the guard may start the engine again.

**Every build that is handed to the user after the first gets a higher `version` in `Cargo.toml`** and in `app.manifest` (then build once without `--locked`, because `Cargo.lock` holds it too). `BUILD` is made from it alone. With the same number the new settings window talks to the old engine without a word, and the user goes on testing the old one.

**Lines for PowerShell** that some tests need. Windows does not run script files here, so they are pasted, each into a window of its own. All were tried without showing their window.

- *The key window*, for 49. It prints the code of each key, whether it is an extended one, and down or up:

  ```powershell
  Add-Type -AssemblyName System.Windows.Forms; Add-Type -ReferencedAssemblies System.Windows.Forms -TypeDefinition 'public class KeyForm : System.Windows.Forms.Form { protected override void WndProc(ref System.Windows.Forms.Message m) { if (m.Msg >= 0x100 && m.Msg <= 0x105 && m.Msg % 4 < 2) System.Console.WriteLine("{0}{1} {2}", (int)m.WParam, (m.LParam.ToInt64() >> 24 & 1) == 1 ? " extended" : "", m.Msg % 2 == 0 ? "down" : "up"); base.WndProc(ref m); } }'; [void](New-Object KeyForm -Property @{ Text = 'Keys' }).ShowDialog()
  ```
- *The window that hangs*, for 13 and 18, for ten minutes:

  ```powershell
  Add-Type -AssemblyName System.Windows.Forms; $f = New-Object Windows.Forms.Form -Property @{ Text = 'This window hangs' }; $f.add_Shown({ [Threading.Thread]::Sleep(600000) }); [void]$f.ShowDialog()
  ```
- *The window that keeps the PC on*, for 42 to 48. Windows asks it before all other programs whether it may shut down, and it says no. The line must print `True`:

  ```powershell
  Add-Type -AssemblyName System.Windows.Forms; Add-Type -Namespace Win -Name First -MemberDefinition '[DllImport("kernel32.dll")] public static extern bool SetProcessShutdownParameters(uint level, uint flags);'; [Win.First]::SetProcessShutdownParameters(0x3FF, 0); $f = New-Object Windows.Forms.Form -Property @{ Text = 'This window keeps the PC on' }; $f.add_FormClosing({ if ($_.CloseReason -eq 'WindowsShutDown') { $_.Cancel = $true } }); [void]$f.ShowDialog()
  ```
- *End the engine in 5 seconds*, for 2, in stage B only. Later it runs as administrator, and this line may not end it:

  ```powershell
  Start-Sleep 5; Get-CimInstance Win32_Process -Filter "Name='MacButWindows.exe'" | ? CommandLine -match '--engine' | % { Stop-Process -Id $_.ProcessId -Force }
  ```

1. **Plain typing.** All letters, digits, punctuation, both Shift keys, Ctrl+Alt+Del. Nothing lost, nothing slow. `live` compares `GetAsyncKeyState` in the callback with the model (first row of section 18), and prints the slowest key and the longest pause of the keyboard thread. The two lines about Windows' key state must say "as expected"; if not, stop here. In a run of its own, click into its console window: it must still end in time.
2. **Off switch.** *Stage A*: the shortcut 10 times; Esc tapped six times while ctrl+option+cmd stay held, quickly, and in another run with 5 s pauses; while typing fast; with Task Manager in front. `live.exe` says "Switched off" and "Switched on" in turn. *Stage B*: the tray 10 times, the shortcut 10 times, also with settings in front, and with a Quick Look preview and the screenshot overlay open (both must close). Then the line that ends the engine: press Return, click into the test document and hold Command and Shift. A new engine comes, and after letting go no key sticks.
3. **Order and delay of sent keys** with Logitech G HUB running (it was running here): in the test document cmd+C and cmd+V as fast as possible, 20 times, and option+arrows held down. Every paste is right and no plain c or v appears. Decides 9.3.
4. **cmd+L**: it locks the PC; sign in again as usual. Type a line within the same minute: nothing sticks.
5. **Administrator windows, app with normal rights. Save first**: some of these keys close windows. Press cmd+W, Q, M and H so that Task Manager comes to the front, let go of Command there, return and type "quit". It must type "quit". The same with Command pressed inside Task Manager and still held on return.
6. **System chords** with Command still held: Start, Task View, Search, emoji. Nothing may open on release. With a normal and an administrator window in front.
7. **cmd+G, cmd+U**: does Windows open Game Bar or Accessibility?
8. **UAC, lock, sleep, unplugging the keyboard. Save first.** While Command or Shift is held: nothing sticks.
9. **Terminals**: cmd+C and cmd+V with and without a selection, while a command runs, in Windows Terminal (PowerShell and Ubuntu tab), cmd.exe, Git Bash, and the terminals inside VS Code, Claude and Visual Studio. There also cmd+D, cmd+Z, ctrl+K, cmd+Backspace: compare with the Limits text. In the Ubuntu tab cmd+Backspace and option+Backspace, before and after adding the two lines to `~/.inputrc`. In VS Code and Visual Studio cmd+K cmd+C comments lines. ctrl+cmd+F once in Visual Studio. Physical ctrl+C still interrupts everywhere.
10. **Text keys** in Notepad, Firefox, VS Code, Obsidian, an Explorer rename box. Again with Num Lock on and off, and with the right-hand Command, Option, Shift and Control. **With text selected**: cmd+A, then cmd+Backspace; a word with option+shift+right, then cmd+Backspace, option+Backspace and ctrl+K; Return in Explorer and cmd+Backspace at once, on a test file. The selected text goes and nothing else. With a word selected by a double click cmd+Backspace may delete other text; the Limits text says so. In the new Outlook, on a test message: cmd+F searches and forwards nothing, cmd+D does nothing.
11. **Option**: characters, held option+minus, all five accents, no menus opening; option+Tab and then an arrow key; option+click and option+drag in Blender; a game that uses Control and A together.
12. **Explorer**: Return, Space and cmd+Backspace in list, desktop, rename box, address bar, search box, folder tree, Gallery, both context menus; type-to-select a name with a space. **shift+cmd+N and a name typed at once, then Return**; Return and cmd+Backspace at once, on a test file. cmd+D and ctrl+K in an Open dialog, on test files: nothing may be deleted. **cmd+comma** with a maximised Explorer window: the folder options are in front, and Esc closes them. In Firefox its settings open.
13. **cmd+Tab** (hold it to the end of the row; click an icon, then Tab again with Command still held), **cmd+`` ` ``, cmd+Q, cmd+H, cmd+M** with Firefox, Blender, a Store app, an administrator window, the window that hangs. **Claude last**: cmd+Q closes all its windows, also the one that guides the tests. **cmd+W** with Notepad, Firefox, Task Manager, Photos, Discord, and our own Settings window.
14. **Top row**: brightness on both monitors, starting downwards, after sleep, after unplugging one; volume display; F13 to F19. The number pad: 53.
15. **fn and Eject**: `fnwatch.exe`, by USB and by Bluetooth, without a driver. Expected: 0 reports. With Magic Utilities: 49.
16. **Screenshots**: both monitors, window picking, **shift+cmd+4 and Space as fast as possible**, over an administrator window and a full-screen game; an open menu with shift+cmd+4, ctrl+shift+cmd+4 and option+shift+cmd+4; **shift+cmd+5** opens Snipping Tool; no shortcut leaves a file; paste into Paint, Discord, Firefox. A click cancels, also when the hand slips a little; a drag along a thin line gives a picture.
17. **Quick Look**: two or more tabs, arrow keys, a photo, a small screenshot, a long PDF, slides, a text, a film, a folder, a broken file, a cloud-only file, a file behind a folder junction. Go through them fast with the arrow keys. Rest the pointer on the info icon, also over a film: the panel comes, and goes with the pointer. Scroll with the wheel, with two fingers and by the bar. Make the window of a PDF wider: the pages grow and the reading place stays. Drag it to the other monitor and back. **Watch for a black flash when the size changes** (section 18).
18. **Force Quit**: the window that hangs; relaunching Explorer (closes its windows, ask first).
19. **Installation**, after question 5. **Save first.** UAC prompt, sign out and in, administrator engine with normal-rights helpers, start at login off and on again, install over a running copy with Settings open (the old window closes, or says that a newer version runs), start a newer copy while the installed one is not running (it asks "Replace it?"), afterwards Quick Look of a PDF and opt+cmd+Eject (both need the helper's token, 13.3), uninstall from Windows' list and install again before a restart, then restart. Reaction of Defender. **Update**: start a build with a higher version while the installed one runs; it must ask "Replace it?", and afterwards About shows the new version. A Settings window of the old version that is still open closes by itself (12.2). **After repeated errors**: end the engine three times within a minute in Task Manager, leave the message open and start the app from the Start menu: it runs, and settings say that shortcuts also work in administrator apps. Uninstall with Settings open, then press Start there: "MacButWindows was uninstalled." **At the end install it again**: stage D needs it running.
20. **Settings** in light and dark, at 125 % and 150 %, with Narrator; recording a shortcut and clicking into another program meanwhile.
21. **Bluetooth**: tests 1, 2 and 14 again. Switch the keyboard off while Command is held, then type on the second keyboard.

**Magic Utilities and the mouse**

22. **Magic Utilities, Automatic**: Mission Control and Launchpad, tapped and held, in Explorer, a browser, a terminal and a full-screen game. Type while one is held. fn+F1 to F12. cmd+Tab slowly and as fast as possible, 20 times: does Task View ever come instead?
23. **The dropdown**: each choice, with settings open, also while cmd is held. With Off: Mission Control opens Task View, never the app switcher. By mouse, by keyboard, and with the wheel over it: nothing changes until a row is clicked.
24. **Uninstall Magic Utilities while the app runs**: with Automatic the top row works again without a restart of the app, and the battery value of Magic Utilities is gone. With "Magic Utilities" chosen, a notification comes. Install it again. By USB and by Bluetooth.
25. **cmd+click** on a link in Firefox and Edge, calmly and with a hand that slips a little: always a new tab. On files in Explorer, a double click, shift+cmd+click. **cmd+scroll** in a browser, also sideways. **cmd+drag** of a test file, by a finger's width and far, cmd released before and after the button: to a folder on the same drive it is moved, to another drive copied, and with shift at the end moved. A shape in PowerPoint and cells in Excel: moved. A click on Task Manager from the app with normal rights. With swapped mouse buttons.

**Battery and brightness keys.** `battery.exe` reads once. With `watch 60` behind it both threads run for a minute and print what they would do; the brightness is not changed.

26. **Brightness keys with Magic Utilities**, by USB: tap, hold, both directions, option+shift. Pull the cable while one is held; lock the PC; press on/off. It must stop at once.
27. **Bluetooth, with Magic Utilities**: the example (are the brightness keys declared there too? does Windows have a level?), then 26 again with the keyboard switched off while a key is held. Change from USB to Bluetooth and back while the app runs.
28. **Bluetooth, without Magic Utilities**: does the keyboard give its level itself, and how fast? Leave it alone for an hour: does it still fall asleep? The first press afterwards must not be lost.
29. **The iPhone** is connected by Bluetooth: its level must never appear.
30. **Uninstall, install and repair Magic Utilities while the app runs**, by USB and by Bluetooth: does its installer ask for a restart that it does not ask for without our app? After uninstalling: is the level from the log gone at once and the keyboard's own there within seconds? With "Magic Utilities" chosen in the dropdown: no notification during a repair, one about 5 s after uninstalling.
31. **Charging**: plug in the cable, without Magic Utilities: does the text say "charging", and does that end at 100 %? Only two reports have been seen so far.
32. **Low battery**: only when it happens. Without Magic Utilities one notice from us, with it only its own.
33. **By USB, without Magic Utilities**: the example. It must say "battery level: declared", and "the keyboard says" and "Windows' own function brings" must show the same level. This is the first time that our way of asking gets an answer.
34. **Tray menu with Magic Utilities**: "Use F1, F2, etc." is grey. With the dropdown on Off it can be clicked.
35. **A notebook, if there is one**, with Magic Utilities: F1 and F2 change only its own display. With the lid closed and a monitor connected: the monitor.

**Eject and Shut Down.** `MacButWindows.exe --eject` and `--power` open the windows without the key. 42, 43, 45 and 46 need it, so 49 comes first. No real drive was ever connected.

**Before 42: save everything, close all programs but the test document, and open the window that keeps the PC on. It stays open until 48 is done.** In the Shut Down window Return means shut down. Unsaved text in Notepad is no protection: the Notepad of Windows 11 keeps it for the next start and closes without a question [R]. That Windows really stops for the window is shown by 47, so 47 comes before 43.

36. **USB stick**: listed with name, letter and size; appears and disappears within 2 s while the window is open. Eject: "You can unplug it now", and it is gone from Explorer.
37. Keep a file from the stick open, then eject: refused, in plain words. Close it, try again. Notepad lets go of a file at once, so take PowerShell: `$x = [IO.File]::OpenRead('E:\test.txt')`, and later `$x.Close()`.
38. USB disk with several partitions: one entry, all letters. A disk from a Mac: listed without a letter. Return again after "You can unplug it now", with a second stick connected: nothing happens. Pull the chosen stick out: nothing is chosen.
39. Card reader empty: not listed. With a card: only the card goes; put it in again and it comes back. If there is one, a player or phone with memory and a card: one entry, both are gone afterwards. Eject a stick while a disc is in the drive, and a stick that also shows a CD drive: the disc worker still looks at such a CD part every second, and three tries should get past that.
40. Optical disc: the drive opens. An opened ISO file and a VHD: not listed. The internal disk: never listed.
41. Nothing connected: says so, closes by itself.
42. Both windows opened by the key, with another program in front: focus is there at once. In the **Eject** window arrows, Return and Esc work. In the **Shut Down** window try only Esc and Cancel. Second press: the first window comes to the front. Force Quit in the same way.
43. **Only if 47 went well, and with the window that keeps the PC on still open**, so that Windows asks if something goes wrong here. ctrl+Eject with ctrl held for some seconds, and Return, R and S pressed meanwhile: nothing happens. The same with Tab first, then Return and Space. Then press Eject in the middle of fast typing in Notepad and type on, with Return at the end, with a stick connected: nothing is ejected. The same with ctrl+Eject.
44. Narrator reads the question, the buttons, the drives and the messages.
45. **Save everything first.** ctrl+shift+Eject: both displays go off and stay off. A key wakes them. Again with the keys held for a second, and with Command let go last.
46. option+cmd+Eject, and Sleep in the dialog: the PC sleeps and stays asleep; no key sticks after waking up.
47. With the window that keeps the PC on: Shut Down. Windows names that window and asks; Cancel there keeps the PC on, and the window is still open. The same with Restart. If Windows does not ask, the PC shuts down: then leave out 43. Once for real only at the very end, after 48, with that window closed.
48. With a second user signed in: refused, with the reason.

**Eject, Clear and the number pad.** In Magic Utilities set Eject to Insert and Clear to NumLock.

49. **Does Eject arrive as Insert? Not measured yet, so this comes before all others with the key.** Switch our app off with the tray icon, open the key window and press Eject in it. Expected: `45 extended down`, then `45 extended up`. If `extended` is missing, stop here: Eject would type a 0. The same with ctrl, shift, option and cmd held, by USB and by Bluetooth. Does it repeat while it is held, and does its release come?
50. **Eject**: the four shortcuts, each with the modifiers let go first and Eject first, with left and right modifiers. Held for some seconds: the window opens once. In a terminal, in Explorer, in Excel, in the app switcher, under the screenshot overlay, after option+Tab: nothing is pasted, nothing switches to overwriting. cmd+C and cmd+V in terminals still work.
51. **option+cmd+Eject, then another key at once** while option is still held: the PC stays awake. Then option+cmd+Eject, and switch the app off in the tray while Command is held: it stays awake too.
52. **The switch "Insert acts as Eject"** off: Eject is Insert, and ctrl+Insert on the second keyboard copies again. The dropdown on Off does the same. With the app off as well.
53. **Number pad** of both keyboards, Num Lock on and off: digits, point, `=`, Enter; with shift held, let go of shift before the digit and after it; with ctrl and cmd (cmd+0). Nothing moves the cursor and no key sticks. option+0233 types é and option+0164 types ¤, also with Num Lock off and in a browser with a page behind the current one: it must not go back. The arrow keys, Home, End and Delete next to the pad do what they always do.
54. **Clear**: in Calculator (typed digits are gone), in Excel on cells with something in them and in a filter list, in Google Sheets on one and on several cells and on another tab of the same browser (nothing), in Notepad (nothing). Held for some seconds, with shift, with option, with cmd. ctrl+Clear is Pause.
55. **Num Lock stays as it is.** Note the lamp on the second keyboard. Press Clear, and Num Lock on that keyboard, ten times quickly, also while typing digits: the lamp never changes, not even for a moment. Quit the app: the pad does what the lamp says, and Num Lock works again. After signing in again too.

**The whole app for the first time**

56. **First start and full stop.** Double-click `target\release\MacButWindows.exe`, and note what Defender or SmartScreen says. Settings are in front and have the focus. Find the icon. Click it off and on, shortcut off and on. A second double click brings the settings to the front. **Quit** in the menu: no `MacButWindows.exe` is left in Task Manager and the keyboard is plain. Start again. Switch it off and end only the engine in Task Manager: a new one comes within a second and is still off. Switch it on, end only the guard: all go and the keyboard is plain. Which is which stands in Task Manager > Details in the column "Command line", which has to be switched on: the engine has `--engine`, the agent `--agent`, the guard nothing.

---

## 17. Build plan

**Step 0, builder F alone:** copy the skeleton into the repo (all files, `Cargo.lock` and the hidden `.cargo` and `.gitignore` included, without `target`). From the research folder copy **only** `app.md`, `capture.md`, `fnkeys.md`, `hook.md` and `shell.md` to `docs/research/`, and `topprobe/src/main.rs` as `mbw-win/examples/fnwatch.rs`, reduced to its `fnwatch` part. The rest of that folder is build output and other people's files, some of them GPL. Replace absolute paths with the user's account name in what is copied. `cargo test` must pass.

**Then each builder works in an own copy of the workspace with an own `CARGO_TARGET_DIR`**, both in the scratchpad. Rust compiles a crate as a whole, so in a shared folder one half-written file would stop everybody. **F is the integrator:** when a builder's crates build and test without warnings, F copies only the files that builder owns into the repo, runs the whole test suite, and tells the others to update. A full target folder was 3 to 9 GB here; 749 GB are free [M]. Nobody commits unless the user asks.

| Builder | Files, and nobody else's | Uses |
|---|---|---|
| **F** foundation, hardware, integration | `Cargo.toml`, all `crates/*/Cargo.toml`, `Cargo.lock`, `.cargo/`, `.gitignore`, `assets/`, `LICENSE`, `THIRD-PARTY.md`, `docs/`; `mbw-win/src/{lib,pump,gdi,monitors,brightness,devices}.rs`, `mbw-win/examples/fnwatch.rs`; `mbw-app/{build.rs,app.manifest}`, `mbw-app/src/main.rs`, `mbw-app/src/engine/osd.rs` | H (`geom`) |
| **H** keyboard | everything in `mbw-core`; `mbw-win/src/{hook,inject,focus,shared}.rs`, `mbw-win/tests/no_key_log.rs`, `mbw-win/examples/{probe,live}.rs`; `mbw-app/src/guard.rs` | P (`launch`, `log`) |
| **A** apps and windows | `mbw-win/src/apps.rs`, `mbw-app/src/engine/{desk,switcher}.rs` | F, `inject::nudge` |
| **P** platform | `mbw-win/src/{launch,pipe,store,log,task}.rs`, `mbw-app/src/install.rs` | H (`config`, `proto`) |
| **E** engine and agent shell | `mbw-app/src/engine/{mod,tray}.rs`, `mbw-app/src/agent/{mod,appsettings}.rs` | all |
| **S** screenshots | `mbw-app/src/agent/shot/*` | F, H (`geom`, `names`) |
| **Q** Quick Look | `mbw-app/src/agent/ql/*`, `mbw-app/src/decode.rs` | F |
| **U** windows | `mbw-app/src/ui/*`, `mbw-app/ui/*.slint`, also the shared `ui/look.slint` and the test helper `ui/screen.rs` | A, P |

Three builders came later: **K** (`driver.rs`, `mouse.rs`, a driver's chords, the mouse hook, the dropdown), **B** (`battery.rs`, `consumer.rs`, `hid.rs`, `examples/battery.rs`) and **J** (`pc.rs`, `pc/real.rs`, `ui/{drives,eject,power}`). The Eject, Clear and number pad keys (6.10) came last, after the merge, in all three crates.

Rules: need a new crate or Windows feature, ask F. Need a changed signature, ask its owner, who tells everyone in the "Uses" column. Unit tests live in the same file; extra test files are named after the owner's module. Nobody runs the whole app while the user works. A new source file in `mbw-core/src`, `mbw-win/src` or `mbw-app/src/engine` also goes into `SOURCES` in `guard.rs`, so that a panic in it can be logged; a test fails until it does. Tests of several builders run at the same time on this PC: use names with the process id, and wait for a state instead of a fixed time.

Order of joining: `mbw-core` is done except for what the live tests show. F writes `gdi.rs` and `monitors.rs` first, because A, S and Q need them. H, P, then E give the first usable build (Command, text keys, terminals, top row, tray, off switch). A, then S, U, then Q. Media in Quick Look comes last and may slip without harm.

**Done means**: no `todo!()` in your files, no warnings, tests of section 15 for your files, and the relevant live tests listed for the user.

---

## 18. What we rely on without proof

| Assumption | If it is wrong |
|---|---|
| `GetAsyncKeyState` in the callback shows the state before the event, without keys we hid | engine repairs may misfire. Tests 1 and 8 would show stuck or doubled keys. **This is the most important thing to check in the first live run** |
| Sending from inside the callback does not stall | one constant (9.3) |
| The hook runs before `RegisterHotKey` is evaluated | the 300 ms rule (9.4) |
| When the hotkey fires, `GetAsyncKeyState` shows its keys as down | after switching on by shortcut, Command has to be pressed again |
| An elevated engine may change the rules of the token of a helper it has just made (13.3) | sleep, restart and shut down from the Eject key do nothing; `engine.log` says "helper: its token". Pictures and PDFs do not depend on it |
| Removing a hook that Windows dropped reports an error (AutoHotkey relies on it [D, its source]) | the reinstall still works; only the counter and one `resync` are missing, `stale` replaces it |
| A keyboard that drops out of Bluetooth sends a removal message | `stale` after 30 s |
| A Win tap or Win chord works while the physical Win key is held but hidden | `SC_TASKLIST` for Start; the others would need another way |
| The mask key keeps menus closed | a menu bar opens after Option; annoying, not harmful |
| `SetForegroundWindow` accepted after a swallowed key | one fallback, then a flashing taskbar button |
| cmd+G and cmd+U are not taken by Windows | that one shortcut opens something; the user can switch Game Bar's shortcut off |
| Explorer opens its rename box within 2 s of the last key | the end of the name would act on the file again: rename instead of confirm, Recycle Bin instead of clearing. Raise the time |
| Explorer's class names in rename boxes | measured for one build; unknown means "typing" |
| Games use the usual window classes | ctrl+A is Home there; off switch |
| `BitBlt` shows administrator windows and full-screen games | black picture; copy the window through WGC instead |
| `NtQueryInformationProcess` class 44, which Microsoft does not document, tells whether a file is the running program (`hold_own_exe`) | installing and the administrator prompt fail with a message; nothing unsafe happens |
| Magic Utilities does not remap Command or Option | Command arrives as another key. Live test 1 is done with it running, and again with it closed |
| The driver's chords (6.8) are as close together inside a low-level hook as in Raw Input, where they were measured | Mission Control opens the app switcher, Launchpad Windows' list of windows. One constant, `TOGETHER_US` |
| Installing, repairing and removing the driver restarts the keyboard and so sends `WM_DEVICECHANGE` | the look once a minute notices it |
| The driver shows up in the device stack by Bluetooth as well | it is taken for no driver: the bare F-keys are ours and fn+F3 opens Task View |
| The mouse hook reports the main button after swapping, `SendInput` wants the side | with swapped buttons cmd+click presses the wrong one |
| Programs take Control from the moment of the event | a program that looks later sees a plain click |
| Windows takes the button-down of a batch as the start of a drag, although Control goes up right after it | cmd+drag does not start |
| While a program in front drags files, the window that has captured the mouse is `CLIPBRDWNDCLASS`, in browsers and other programs as in the one that was measured | a cmd+drag of 4 to 59 pixels outside Explorer ends as a copy |
| Chromium drags a link only after 40 points | the release of a longer way is plain, so the link opens in the same tab or is dragged |
| The time a click takes in the hook does not disturb the mouse | the pointer stutters while Command is held |
| The driver sends the same media keys by Bluetooth | F1 and F2 do nothing there with Magic Utilities |
| The keyboard answers a question about its battery, by USB and by Bluetooth. Never seen yet | no level without Magic Utilities; a silent keyboard is asked less and less often |
| A question every 30 minutes does not keep it awake by Bluetooth | a shorter battery life; ask less often |
| Usage 0x44 means "charging" on this keyboard, as in the standard | the word "charging" is wrong, or a notice is missing |
| The lines in Magic Utilities' log keep their form | no level with Magic Utilities |
| Windows asks before it changes the driver, and 2 s are enough to close | Magic Utilities' installer wants a restart |
| On a notebook Magic Utilities changes the built-in display, and only that one | F1 and F2 do nothing there while that display is on; the brightness slider of Windows still works |
| Magic Utilities sends Eject, set to Insert, with the flag for extended keys. **Not measured** | Eject types a 0, because without the flag it is the 0 of the number pad. Then `key_down` in `engine.rs` has to look for another sign |
| Windows switches its note about Num Lock for a hidden key as well, and our second press, hidden too, switches it back | each press of Clear changes Num Lock. Digits are typed all the same; the lamp of another keyboard and the state after quitting would show it |
| Windows' Calculator is `CalculatorApp.exe` inside its frame. The method is tested with a window of our own [M], the name is [B] | Clear does nothing there |
| `VK_CLEAR` does no harm in ordinary programs | something is cleared that should not be |
| `CM_Request_Device_EjectW` works with normal rights for USB devices | "Windows does not let you eject"; use Windows' own icon |
| A new Eject, Shut Down, Force Quit or Settings window gets the focus although the engine started it | arrows and Return need a click first; at the very first start the welcome page may stay behind other windows |
| The hook thread gets its beat every 100 ms, also on a busy PC | after a pause of 0.3 s Command has to be pressed again. `live` prints the longest pause (9.2) |
| Windows builds an Alt code from the digits that we send when Num Lock is off | option+0233 types nothing or something else then. Live test 53 |
| Ctrl+E is the search in the new Outlook too | cmd+F does nothing or something else there: leave the key out |
| The folder options that the agent opens come to the front | cmd+comma in Explorer seems to do nothing: wait up to 2 s for a window of that process and call `apps::activate`. Live test 12 |
| Option and Shift do not switch the input language. Windows does that when Alt+Shift (or Ctrl+Shift, if set) goes down and up with nothing in between, and after option+shift+left it sees just that. **With a single layout, as on this PC, it cannot happen** | with several layouts the language changes: tap the mask key at the end of `restore` when two of Alt, Ctrl and Shift are visible, and when `key_down` hides a key while two are |
| `GetAsyncKeyState` shows ctrl while the Shut Down dialog opens | after 400 ms the dialog accepts clicks although ctrl is held, and it misses very short keys that another window gets; keys together with ctrl still do nothing, also on a button with the focus |
| A volume of a disc is called `\Device\CdRom…` | the disc is not listed |
| A device that had all its media ejected can be unplugged | same as pulling out a card after ejecting it |
| `SC_MONITORPOWER` through `DefWindowProcW` of our own window switches all displays off | displays stay on; nothing else happens |
| Quick Look: a document and a WARP device that are kept draw many heavy pages without trouble. Tested with small samples, not with large scans or many embedded fonts | `Reader` notices errors and starts a new child; lower the 1000 pages (11.9) |
| Quick Look: nobody sees a black flash between `SetWindowPos` and the drawing | only when the size changes: `DwmFlush` just before `show_on_top`. Not built in, because it has no time limit |
| Quick Look: WIC's bicubic filter makes enlarged screenshots pleasant to read | `WICBitmapInterpolationModeHighQualityCubic`, or 1:1 up to 1.3 |
| Quick Look: `WM_MOUSELEAVE` comes for a window that never gets the focus | the info panel stays open: ask for the pointer every 100 ms while it is open |
| Quick Look by touch was never tried | the info panel may stay until the next tap |
| Defender accepts an unsigned hook program | the user decides about an exception. The app never adds one |
| Smart App Control does not switch to blocking | the app cannot start at all (13.6). Question 5 |

---

## 19. Questions for the user

1. **cmd+L.** It locks the PC. Windows does this before any app can stop it. The only way round is a Windows policy that switches all locking off for the seconds in which Command is held (section 10). Leave it, or try that as an extra with its own administrator prompt?
2. **Blender and games.** Option and ctrl+A/E/K stay the program's own keys there, because they need them. Is this fixed exception fine, although "no per-app exclusions" was decided?
3. **cmd+click and cmd+scroll.** Answered: they act like Ctrl+click and Ctrl+scroll (6.9). A switch in settings turns that off.
4. **fn.** Answered: Magic Utilities, which can be switched off in settings (11.3).
5. **Smart App Control** may start blocking unsigned programs on this PC, probably around 2027-02-08 or earlier (13.6). Switch it off before installing, sign the app with a paid certificate, or take the risk?

None of the open ones blocks the build. Question 5 should be answered before live test 19.

---

## 20. Not in version 1

By the user's decision: Spotlight-style launcher, Spaces with ctrl+arrows, screenshot thumbnail, per-app exclusions, automatic off in games, F-keys through right Command.

By this design: fn without a driver (11.11), cmd+L for apps, remapping of single shortcuts, live reload of the settings file, detection of text fields, HDR screenshots (both monitors run in SDR [M]), window shadows in screenshots, animated GIFs, syntax colours, preview of Office files beyond their thumbnail, rendered HTML and Markdown in the preview, zoom, text selection, page thumbnails and Page Up/Down inside the preview, automatic updates, code signing.
