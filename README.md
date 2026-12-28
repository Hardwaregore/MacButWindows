# MacButWindows

MacButWindows gives Windows 11 the keyboard shortcuts of a Mac. It is made for an Apple keyboard on a Windows PC, and works with any other keyboard too.

- The **Windows key is Command** and **Alt is Option**. cmd+C copies, cmd+Tab switches apps, cmd+Q quits.
- Text keys work as on a Mac: cmd+left goes to the start of the line, option+left goes back one word, option+G types ©.
- Explorer works like Finder: Return renames, cmd+Backspace moves to the Recycle Bin, Space shows a preview (Quick Look).
- Screenshots to the clipboard with shift+cmd+3 and shift+cmd+4, an app switcher with large icons, and a Force Quit window.
- With Magic Utilities the Eject key works: it ejects USB drives and discs, turns the displays off, or puts the PC to sleep.
- Every number pad types digits, whatever Num Lock says, and Clear is Esc in Calculator and Delete in Excel and Google Sheets.
- The top row does what is printed on an Apple keyboard: brightness, Task View, Start, music, volume. It also works together with Magic Utilities.
- In terminals the real Control key stays untouched, so ctrl+C still stops a command.

It runs quietly next to the clock. It changes no Windows settings, needs no internet, and never stores what you type.

**State of this version: 0.1.2.** Everything is built and tested automatically. At a real keyboard only the first tries are done. The list of live tests is in [docs/DESIGN.md](docs/DESIGN.md), section 16. Do these before you rely on it.

## Switch it off

You are never stuck with it. Any of these gives you the normal Windows keyboard back:

| How | What happens |
|---|---|
| Press **ctrl+option+cmd+Esc** | off; the same keys switch it on again |
| **Click** its ⌘ icon next to the clock | off or on |
| **Right-click** the icon, then **Quit** | the program ends |
| In **Task Manager**, end every `MacButWindows.exe` | the program ends, even if it hangs |

Off means that every key goes to Windows unchanged. Normally the program then does not see the keyboard at all. Only if another program uses the same on/off shortcut does it keep watching for that one shortcut. If it ever crashes, Windows gets the keyboard back at once.

Off lasts until you switch it on, start the program again or sign in again. To keep it off, switch off **Start at login** and quit.

## Build

You need Windows 11, [Rust](https://rustup.rs) (made with 1.101) and the "Desktop development with C++" part of the Visual Studio Build Tools.

```
cargo build --release -p mbw-app
```

The program is one file: `target\release\MacButWindows.exe`, about 11 MB. It needs no other files. The build takes about three minutes.

## Start

Double-click `MacButWindows.exe`. No installation is needed.

- The ⌘ icon appears next to the clock. Windows hides new icons: click the small arrow there and drag the icon onto the taskbar.
- The very first time, the settings window opens by itself. Later, right-click the icon and choose **Settings**, or start the program again.
- Without installation, the shortcuts do not work in windows of programs that run as administrator, such as Task Manager. There you have the normal Windows keys.

## Install

Installing makes the program start when you sign in, and makes the shortcuts work in administrator windows too.

1. Open **Settings > General** and switch on **Start at login as administrator**.
2. Windows asks for permission once. Say yes.

You can also run `MacButWindows.exe --install`. The program is copied to `C:\Program Files\MacButWindows`, and gets an entry in the Start menu, in the list of installed apps and in Task Scheduler. To update, start the newer program and choose **Replace**, or run it with `--install`. If the settings window of the old version is still open, it closes by itself when you start the newer program. Windows asks for permission each time, because `Program Files` is protected. Only the new version then starts at login.

The program is not signed. Windows may warn about it. If **Smart App Control** is on, or Windows switches it on later, it blocks programs like this one, and there is no exception for a single program.

## Uninstall

Open Windows **Settings > Apps > Installed apps**, find MacButWindows and choose **Uninstall**. Or run `MacButWindows.exe --uninstall`. The last file disappears at the next restart.

Your settings stay in `%APPDATA%\MacButWindows` and the logs in `%LOCALAPPDATA%\MacButWindows`. Delete both folders if you do not want them any more.

If you only want to stop the start at login, switch it off in **Settings > General**.

## Shortcuts

cmd is the Windows key, option is Alt. The settings window shows the most important ones.

**Editing**

| Press | Result |
|---|---|
| cmd+C, cmd+V, cmd+X | copy, paste, cut |
| cmd+Z, shift+cmd+Z | undo, redo |
| cmd+A, cmd+S, cmd+F | select all, save, find |
| cmd + any other letter or digit | the same as Ctrl with that key in Windows, if it is not listed here |

**Moving in text** (add shift to select)

| Press | Result |
|---|---|
| cmd+left, cmd+right | start, end of the line |
| cmd+up, cmd+down | top, end of the document |
| option+left, option+right | previous, next word |
| option+Backspace | delete the word |
| cmd+Backspace | delete to the start of the line |
| ctrl+A, ctrl+E, ctrl+K | start of the line, end of the line, delete to the end of the line |
| option + a key | special characters as on a US Mac keyboard; option+E, then E types é |

**Apps and windows**

| Press | Result |
|---|---|
| cmd+Tab, shift+cmd+Tab | app switcher, forwards and backwards. While it is open: arrow keys, Q quits, H hides, Esc cancels |
| cmd+`` ` `` | next window of this app |
| cmd+Q, cmd+W | quit the app; close the window or tab |
| cmd+M, cmd+H | minimise; hide the app |
| ctrl+cmd+F | full screen |
| cmd+comma | settings of this app |
| option+cmd+Esc | Force Quit |

**Mouse**

| Do | Result |
|---|---|
| cmd+click | the same as Ctrl+click in Windows: open a link in a new tab, select several files |
| cmd+scroll | the same as Ctrl and the wheel: zoom |

You can switch both off in **Settings > Keyboard**.

**Files, in Explorer and on the desktop**

| Press | Result |
|---|---|
| Return | rename |
| Space | Quick Look: a large preview of the file. The arrow keys show the next file; Space or Esc closes it |
| cmd+O, cmd+down | open |
| cmd+up | enclosing folder |
| cmd+Backspace | move to the Recycle Bin |
| shift+cmd+N, cmd+I | new folder; properties |
| cmd+[, cmd+] | back, forward |

**System**

| Press | Result |
|---|---|
| cmd+Space | Windows Search |
| ctrl+cmd+Space | emoji |
| ctrl+cmd+Q | lock the PC |
| shift+cmd+3 | copy a picture of the monitor under the pointer |
| shift+cmd+4 | copy a picture of an area. Press Space first to take a window |
| shift+cmd+5 | Windows' Snipping Tool (what Win+Shift+S opens) |
| ctrl+option+cmd+Esc | MacButWindows on or off (you can change this one) |

ctrl+shift+cmd+3, ctrl+shift+cmd+4 and option+shift+cmd+4 copy as well. MacButWindows saves no files. Snipping Tool saves its pictures in your Screenshots folder, unless you switched that off there.

**Top row of an Apple keyboard**

| Key | Result |
|---|---|
| F1, F2 | brightness of the monitor under the pointer |
| F3, F4 | Task View, Start |
| F7, F8, F9 | previous, play or pause, next |
| F10, F11, F12 | mute, quieter, louder |

With option+shift the brightness and volume steps are smaller. With ctrl, option or shift you get the real F-key, so option+F4 still closes a window. If you want plain F-keys, switch on **Settings > Keyboard > Use F1, F2, etc. as standard function keys**.

**With Magic Utilities** its driver does the top row, and MacButWindows adds what it cannot do: F1 and F2 change the brightness of the monitor under the pointer. For F1 to F12 hold fn. The switch for standard function keys is grey then, because Magic Utilities decides that. MacButWindows notices by itself when Magic Utilities is installed or removed. If you want something else, choose **Settings > Keyboard > Work with Magic Utilities**: Automatic, Magic Utilities or Off. Choose **Off** if its trial has ended and the printed functions stop working.

**Eject, Clear and the number pad**

| Press | Result |
|---|---|
| Eject | a window with your USB drives, cards and discs. Return ejects the one that is marked |
| ctrl+Eject | a window that asks: restart, sleep or shut down |
| ctrl+shift+Eject | turns the displays off |
| option+cmd+Eject | puts the PC to sleep |
| Clear | Calculator: like Esc. Excel and Google Sheets: empties the cells. Num Lock never changes |
| 0 to 9 and the point on the number pad | always digits, on every keyboard, whatever Num Lock says |

The Eject key needs **Magic Utilities**. In that program, set **Eject to Insert** and **Clear to NumLock**. Do not choose Off there: it hides the key from every program, so MacButWindows cannot see it either. The displays go off and the PC goes to sleep only after you have let go of all keys.

MacButWindows cannot tell which keyboard a key came from. So the **Insert key of every other keyboard acts as Eject too**, and ctrl+Insert and shift+Insert do not copy and paste. If you need them, switch off **Settings > Keyboard > Insert acts as Eject**. The Num Lock key of every keyboard acts as Clear.

**Keyboard battery**: the level is in the tooltip and the menu of the ⌘ icon, and in **Settings > Keyboard**. With Magic Utilities it comes from that program's log and can be some hours old, so its time is shown with it. A level older than a day is not shown.

**Terminals.** cmd+C and cmd+V copy and paste. Windows Terminal also gets cmd+T, N, W, F, K, the digits for its tabs, and cmd+plus and minus. Everything with the real Control key goes to the terminal unchanged.

## Known limits

- **cmd+L locks the PC.** Windows does this before any program can stop it.
- **fn and Eject** do nothing without Magic Utilities. Windows gets no signal from them. The Eject key set to Insert has not been tried on a real keyboard yet. If another driver for the top row is installed, such as Apple's own, MacButWindows leaves the top row to it, except F3 and F4.
- **With Magic Utilities**, if cmd and Tab go down at the very same moment, Task View opens instead of the app switcher. Its Mission Control key looks exactly like that.
- **With Magic Utilities still installed but "Off" in our settings**, F1 and F2 do nothing and no battery level is shown by USB.
- **On a notebook with Magic Utilities**, F1 and F2 change only the notebook's own display while that is on.
- **Windows of administrator programs** get the shortcuts only after installation (see above). Force Quit cannot end such programs; use Task Manager.
- **cmd+drag** is a plain drag. Files are moved on the same drive and copied to another one, as always in Windows. To move them there as well, hold shift when you let go.
- **Blender and games** keep Option, ctrl+A, ctrl+E and ctrl+K for themselves. In a few games the program may not notice that it is a game; switch it off there. cmd+Q and cmd+W close a running game at once, so switch MacButWindows off while you play.
- **Text selected with the mouse**: the program does not see it. To delete it, press Backspace alone. cmd+Backspace and ctrl+K may delete other text.
- **cmd+comma** does nothing in Chrome, Edge and Brave. The browser lets no other program open its settings.
- **VS Code and Claude**: the program cannot see whether you are in the editor or in the built-in terminal. In the terminal cmd+Z, ctrl+K and cmd+Backspace act as in the editor. In VS Code's terminal cmd+D also ends the shell if the line is empty. To copy files in VS Code's file list with cmd+C, add the two lines shown on the Shortcuts page of the settings.
- **Ubuntu in Windows Terminal** needs two lines in `~/.inputrc`, one for cmd+Backspace and one for option+Backspace. They are on the Shortcuts page too.
- **ctrl+K in a list** that is not a text box may mark the rest of the list and press Delete.
- **Brightness** works only on monitors that accept commands over their cable. For others a message says so.
- **While an Apple keyboard is connected**, the top row of a second keyboard does media and brightness as well (not with Magic Utilities).
- **The number pad cannot move the cursor** while MacButWindows is on, and Num Lock cannot be switched. option with the number pad still types Windows' Alt codes.
- **Clear in Excel** does not delete while a list or a menu is open.
- **Clear in Google Sheets** works in Firefox, Chrome, Edge, Brave and Vivaldi. MacButWindows knows Sheets by the title of the browser window, so Google must be set to English. In the address bar Clear then deletes the next character.
- **option+shift+cmd+4** closes an open menu. To picture a menu, use shift+cmd+4.
- **Quick Look** shows pictures, PDF, text, code, sound and video. Scroll through a PDF or a text with the wheel, two fingers or the scroll bar. A wider window makes the pages bigger. A very long screenshot, such as a whole web page, scrolls as well. Point at the **i** at the top right to see kind, size and date. Word, Excel, PowerPoint and RTF files show only a card with their facts and a small picture, if Windows has one. HTML, Markdown and CSV show their source text. Page Up and Page Down go to another file, not to another page. Files that are only in the cloud are not downloaded.
- Option types the characters of the **US** keyboard.

## If something goes wrong

- *A key does nothing or the wrong thing*: press ctrl+option+cmd+Esc and try the key again. If it is right now, it was MacButWindows.
- *Space opens two previews*: PowerToys Peek uses Space too. Switch one of them off.
- *The settings say "MacButWindows is not running"*: click **Start**.
- The log is under **Settings > About > Log folder**. It contains no keys, no window titles and no file names of yours.

## For developers

```
cargo test --workspace                       # about 640 automatic tests, less than a minute after the build
cargo clippy --workspace --all-targets
cargo build --release -p mbw-win --examples  # the programs for the live tests, in target\release\examples
```

`live.exe` is the first live test: it takes the keyboard for about a minute and then ends by itself. `battery.exe` shows what the keyboard says about its battery and only reads. Start them from an open PowerShell window. Build before a live test, not during it.

The automatic tests install no keyboard or mouse hook, send no keys, eject nothing, never put the PC to sleep, and touch no window that is not theirs.

- `crates/mbw-core`: the rules and the key engine, without any Windows code
- `crates/mbw-win`: everything that talks to Windows
- `crates/mbw-app`: the program and its windows
- [docs/DESIGN.md](docs/DESIGN.md): how it works and why
- [THIRD-PARTY.md](THIRD-PARTY.md): licences of the software inside

Our own code is under the MIT licence for now (see [LICENSE](LICENSE)). The settings windows use [Slint](https://slint.dev).
