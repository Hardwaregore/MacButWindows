# Explorer, windows and system shortcuts: research notes

Date 2026-12-27. PC: Windows 11 Pro for Workstations, build 26300.10253, US layout.
Labels: **[M]** measured on this PC today. **[D]** documented by the vendor, URL given. **[S]** read in shipping source code, URL given. **[R]** reported by third parties, URL given, not verified here. **[B]** my belief, needs a test.

Prototypes (mine, in `<scratchpad>/shell/src`): `gate.rs` (focus gate), `optkeys.rs` (character table generated from CLDR), `optengine.rs` (dead-key state machine, 10 unit tests pass), `lib.rs` (window list helpers), `bin/*.rs` (probes). They build with `windows` 0.62.

## 0. Things the architect should know first

1. **cmd+L will lock the PC.** Windows handles physical Win+L below low-level hooks, so swallowing the key does not stop it. This hits "address bar" in every browser and Explorer. See section 8. It needs a product decision.
2. **This PC has two monitors, not one.** [M] `SM_CMONITORS` = 2, there is a `Shell_SecondaryTrayWnd`, and the second screen sits at negative coordinates (x = -3072, y = -260 in DPI-virtualised units, 2560x1440). It may be virtual, but overlays, the switcher and screenshots must handle negative origins and mixed DPI.
3. **The Explorer focus test is cheap enough to run inside the hook.** [M] 1.4 us median, 1.6 us p99, 44 us worst of 20,000. No cache and no WinEvent hook is needed for it. UI Automation (70 ms worst) and the shell COM walk (338 ms worst) must never run in the hook.
4. **Return-to-rename is safe with an allow-list.** [M] The rename box, search box, address bar, command bar, navigation tree and the Windows 11 context menu all report a different focused class from the file list.
5. **Hung windows appear twice**, once as a "Ghost" window belonging to a process that is not the app. Force Quit must map it back or it will aim at the wrong process. See section 6.
6. **cmd+shift+Backspace must never become Shift+Delete** (permanent delete in Explorer). See section 1.4.
7. **Option+letter breaks Alt+letter shortcuts**, and Blender (open on this PC today) lives on them. See section 9.6.

## 1. Finder-style keys in Explorer

### 1.1 What the focus looks like in each place [M]

`GetGUIThreadInfo(0)` -> `hwndFocus`, then parents. Measured on Explorer windows and a file dialog that I opened.

| Where the focus is | Focused class | Parent chain (short) | GUITHREADINFO flags |
|---|---|---|---|
| File list | `DirectUIHWND` | `SHELLDLL_DefView` < `CtrlNotifySink` < `DirectUIHWND` < `DUIViewWndClassName` < `ShellTabWindowClass` < `CabinetWClass` | 0 |
| Rename box in the list | `Edit` | `CtrlNotifySink` < `DirectUIHWND` < `SHELLDLL_DefView` < ... < `CabinetWClass` | 1 (caret blinking) |
| Search box | `InputSiteWindowClass` | `Microsoft.UI.Content.DesktopChildSiteBridge` < `CabinetWClass` | **0, no caret** |
| Address bar | `InputSiteWindowClass` | same as the search box | **0, no caret** |
| Command bar button | `InputSiteWindowClass` | same as the search box | 0 |
| Navigation tree | `SysTreeView32` | `NamespaceTreeControl` < `CtrlNotifySink` < ... < `CabinetWClass` | 0 |
| Windows 11 item context menu open | `InputSiteWindowClass` | `DesktopChildSiteBridge` < `ShellTabWindowClass` < `CabinetWClass` | 0 |
| File dialog, name box | `Edit` | `ComboBox` < `ComboBoxEx32` < `#32770` | 1 |
| File dialog, file list | `DirectUIHWND` | `SHELLDLL_DefView` < ... < `DUIViewWndClassName` < `#32770` | 0 |
| Desktop icons (structure only, focus not tested) | `SysListView32` | `SHELLDLL_DefView` < `Progman` | - |

Consequences:

- The XAML parts of Explorer have no Win32 caret, so "is a caret blinking" misses the search box and the address bar. PowerToys Peek hit the same thing: it now treats any focused class containing "Edit" or "Input" as typing and keeps the caret only as a fallback. [S] https://github.com/microsoft/PowerToys/blob/8304b13d74db6c51168297d46a7842823c706a26/src/modules/peek/Peek.UI/Helpers/FileExplorerHelper.cs
- HWND focus cannot tell a XAML text box from a XAML button. It does not have to. Use an **allow-list**: Finder keys work only when the focused class is `DirectUIHWND` or `SysListView32` **and** its parent is `SHELLDLL_DefView` **and** the root is `CabinetWClass`, `Progman` or `WorkerW`. Everything unknown falls through to normal typing. Explorer's Home page and any future XAML file list then fail safe.
- Classic Win32 menus set `GUI_INMENUMODE` or `GUI_POPUPMENUMODE`, so check the flags as well. [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-guithreadinfo The classic menu ("Show more options") case itself was not measured.

### 1.2 The gate

Full code in `gate.rs`. It allocates nothing and sends no window messages.

```rust
pub enum Place { ExplorerItems, DesktopItems, DialogItems, ExplorerTree, ExplorerRename, ExplorerXaml, Menu, Other }

pub fn place() -> Place { unsafe {
    let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    if GetGUIThreadInfo(0, &mut g).is_err() || g.hwndFocus.is_invalid() { return Place::Other; }
    if (g.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE)).0 != 0 { return Place::Menu; }
    let f = g.hwndFocus; let root = GetAncestor(f, GA_ROOT);
    // compare class names of f, GetAncestor(f, GA_PARENT) and root, as in the table above
} }
```

`GetGUIThreadInfo(0)` can return invalid handles while a window is losing activation. [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getguithreadinfo Treat that as `Other`.

### 1.3 Cost, and what may run where [M]

| Call | Median | Worst seen | In the hook? |
|---|---|---|---|
| `GetGUIThreadInfo(0)` + `GetClassNameW` | 0.6 us | 13 us | yes |
| Whole gate | 1.4 us (p99 1.6 us) | 44 us | yes |
| UIA `GetFocusedElement` + control type | 1.5 ms (p90 1.8 ms) | 70 ms | no |
| `IShellWindows` walk + selection count, 1 window open | 6.3 ms | 338 ms | no |
| `EnumWindows` + Alt+Tab filter, about 245 top-level windows | 0.37 and 0.40 ms | two runs | no, UI thread |
| exe path + AUMIDs for 5 windows | 4.1 ms and 37 ms | two runs | no, cache per HWND |

The hook budget is `LowLevelHooksTimeout`, capped at 1000 ms since Windows 10 1709. On Windows 7 and later a hook that times out can be removed silently, and the app cannot tell. [D] https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc The value is not set in this PC's registry. [M] So the hook thread should do only the gate, the state machine, `SendInput` and `PostMessage`. Shell COM and UIA go to an STA worker thread, overlays to the UI thread.

About WinEvent hooks: with a thread-scoped `EVENT_OBJECT_FOCUS` hook, moving between HWNDs raised events, but moving from the search box to the address bar (same XAML island) raised none. [M] An event-driven cache would therefore go stale inside XAML. Polling the gate at key time is simpler and has no staleness. `EVENT_SYSTEM_FOREGROUND` is still wanted for the app MRU list (section 2) and for resetting a pending dead key (section 9).

### 1.4 Key map

Modifiers must match exactly. Every injected chord first neutralises the modifiers that are logically down (section 10).

| Mac key | `ExplorerItems`, `DesktopItems` | `ExplorerTree` | `DialogItems` | Text places |
|---|---|---|---|---|
| Return | F2 (first press only, ignore auto-repeat) | pass | pass (default button) | pass |
| cmd+O, cmd+Down | Enter | pass / Enter | Enter | normal cmd map |
| cmd+Up | Alt+Up | Alt+Up | Alt+Up | Ctrl+Home |
| cmd+[ and cmd+] | Alt+Left, Alt+Right | same | same | same |
| cmd+Backspace | Delete | **nothing** (Delete on the tree would delete the folder [B]) | nothing | delete to line start |
| **cmd+shift+Backspace** | **swallow, do nothing** | swallow | swallow | normal text map |
| cmd+shift+N ("Create a new folder" [D]) | Ctrl+Shift+N | Ctrl+Shift+N | Ctrl+Shift+N | Ctrl+Shift+N in `CabinetWClass` |
| cmd+I | Alt+Enter (properties) | same | pass | Ctrl+I |
| cmd+shift+G | Ctrl+L (address bar) | same | same | same |
| Space | Quick Look (other topic) | pass | optional | pass |

Sources for the Mac side: https://support.apple.com/en-us/102650 [D]. For the Windows side (F2 rename, Delete to Recycle Bin, Shift+Delete permanent, Alt+Up, Ctrl+Shift+N, Ctrl+L, Alt+Enter properties): https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec [D]. That Return renames in Finder is not on Apple's page; it is the user's stated wish.

- On a Mac shift+cmd+delete empties the Trash. On Windows Shift+Delete deletes for good. If the hook injects Delete while the physical Shift is down, files are lost without the Recycle Bin. Match cmd+Backspace only with Shift up, and re-check Shift at injection time.
- The shell can start a rename without any key: `IFolderView2::SelectItem(i, SVSI_EDIT)` opened the rename box. [M] F2 is simpler and also works on the desktop, so use F2 and keep this as a fallback.
- Type-ahead: Explorer lets you type part of a name, and names contain spaces. If a printable key went to the file list in the last second or so, pass Space through instead of opening Quick Look. [B] on the exact window.
- Peek does not swallow Space, it lets Explorer see it as well. [S] https://github.com/microsoft/PowerToys/blob/8304b13d74db6c51168297d46a7842823c706a26/src/modules/peek/peek/dllmain.cpp

### 1.5 Finding the right tab for selection work (worker thread) [M]

`IShellWindows` gives one entry per tab. `QueryService(SID_STopLevelBrowser)` -> `IShellBrowser::GetWindow` returned the `ShellTabWindowClass` HWND, and its `GA_ROOT` is the `CabinetWClass`. The active tab is the first `ShellTabWindowClass` child: compare with `FindWindowExW(cabinet, None, "ShellTabWindowClass", None)`, as Peek does. [S] https://github.com/microsoft/PowerToys/blob/8304b13d74db6c51168297d46a7842823c706a26/src/modules/peek/Peek.UI/Extensions/HWNDExtensions.cs For the desktop use `FindWindowSW(..., SWC_DESKTOP, ..., SWFO_NEEDDISPATCH)`.

Side effect to handle: after an Explorer window closed, the foreground window was a **hidden** `CabinetWClass`. [M, seen after one of three closes; another prototype was running on this PC at the time, so its part in this is not excluded] Treat an invisible foreground window as "no app", or cmd+Q and cmd+H will act on nothing or on the wrong app.

## 2. cmd+Tab

### 2.1 Recommendation: a custom app switcher, with native Alt+Tab as a setting

The user chose "cmd+Tab switches apps" and "cmd+backtick cycles one app's windows". Windows' own Alt+Tab switches **windows** ("Switch between open windows", [D] Microsoft list above), so a synthesised Alt+Tab does not deliver the choice and makes cmd+backtick nearly redundant.

| | Synthesised Alt+Tab | Custom switcher |
|---|---|---|
| Unit | windows | apps, as on the Mac |
| Q and H on the selected app | no | yes |
| Alt goes logically down | yes, so menu and stuck-Alt risks | no |
| Bringing the target forward | done by Explorer, solid | our job (2.4) |
| Work | small | overlay, icons, MRU, app identity |
| If our process dies mid-gesture | Alt stays stuck down | overlay disappears |

Ship the custom one as default. Offer "cmd+Tab shows windows (Windows switcher)" as a setting. Physical option+Tab still reaches the Windows switcher in both cases, because Tab is not in the option table.

Does injected Alt+Tab work on this build at all? [R] Yes: on 26300.9818 a script using `keybd_event` drove the modern switcher, one step per Tab. https://github.com/nvaccess/nvda/issues/21092 The old "needs UIAccess" problem concerns the **classic** switcher (`AltTabSettings=1`), which win32k creates in the injecting process. [R] https://github.com/AlkaidLab/foundation-sunshine/pull/1741 `AltTabSettings` is not set here. [M]

### 2.2 Release semantics, custom switcher

State lives in the hook thread. The overlay only receives messages. Both Command keys are already swallowed, so the system never sees Win or Alt.

| State | Event (physical) | Action | Swallow |
|---|---|---|---|
| Idle | Tab down, cmd held, no ctrl/option | snapshot the app list, select index 1 (shift: last), post Open, start a 120 ms show timer | yes |
| Open | Tab down | next, wrap. Auto-repeat: next, but stop at the end | yes |
| Open | shift+Tab, or backtick | previous | yes |
| Open | Right / Left | next / previous | yes |
| Open | Q | quit the selected app (section 4), keep the overlay, drop it from the list when its windows are gone | yes |
| Open | H | hide or unhide the selected app (section 5) | yes |
| Open | Esc | cancel: close the overlay, stay where we were, go to Cancelled | yes |
| Open | any other non-modifier key | ignore, so nothing leaks into the app behind | yes |
| Open | mouse click on an icon | commit that app | - |
| Open | last Command key up | commit the selection, go Idle | yes |
| Cancelled | Command up | go Idle | yes |
| any | session lock, desktop switch, app switched off, hook reinstall | cancel, go Idle | - |

- The key-up of every key whose key-down was swallowed must be swallowed too, even after the state changed.
- "Last Command key up" means a count of both Command keys.
- A quick tap (released before 120 ms) switches without drawing anything.
- Shift must be tracked but not swallowed. It is harmless on its own.
- Mac behaviour source for Tab, backtick, arrows, H, Q, click, and "minimised windows are not restored unless option is held": https://www.macrumors.com/how-to/macos-app-switcher-tips-hidden-tricks/ [R]. Apple documents cmd+Tab and shift+cmd+Tab. Esc to cancel is [B].
- The secure desktop (UAC, lock) eats the Command key-up. Register `WTSRegisterSessionNotification` and an `EVENT_SYSTEM_DESKTOPSWITCH` (0x0020) hook and reset the engine there. [D] https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants

### 2.3 Semantics if the native fallback is selected

First Tab: `[LAlt down, Tab down, Tab up]` in one `SendInput`. Next Tabs: `[Tab down, Tab up]`, with the physical Shift passing through for reverse. Arrows and Esc pass through physically while Alt is logically down. Command up: `[LAlt up]`, which commits. Esc: pass it, then inject `LAlt up`; Esc cancels without activating. [D] AutoHotkey documents the same cancel rule: https://www.autohotkey.com/docs/v2/Hotkeys.htm#alttab Always inject `LAlt up` on reset, on switching the app off, and in the panic/exit handler.

### 2.4 App list and activation

**Which windows count** [D rule] https://devblogs.microsoft.com/oldnewthing/20071008-00/?p=24863 : visible, not cloaked, and either `WS_EX_APPWINDOW` or (root owner's last visible active popup is the window itself, and not `WS_EX_TOOLWINDOW`). Implemented in `lib.rs::switchable`. It returned exactly the 5 real app windows out of 244 here. [M] Cloaked matters: a `ApplicationFrameWindow` (cloak 2) and a `CoreWindow` of TextInputHost (cloak 2) were "visible" but not real. [M] Cloak value 2 also marks windows on other virtual desktops, so version 1 covers the current desktop only, like the default Alt+Tab.

**App identity**: `window AUMID` -> else `process AUMID` -> else lower-case exe path. This is close to the taskbar's grouping rule; explicit window AUMIDs exist to split or join taskbar buttons. [D] https://learn.microsoft.com/en-us/windows/win32/shell/appids Seen here [M]:

| App | Window AUMID | Process AUMID | Key used |
|---|---|---|---|
| Firefox Developer Edition | `CA9422711AE1A81C` | none | window AUMID |
| Claude (packaged Electron) | none | `Claude_pzs8sxrjxfjjc!Claude` | process AUMID |
| Blender 5.3 | `blender.5.3` | none | window AUMID |
| Explorer window | none | none | exe path |
| Logitech G HUB | none | none | exe path |

APIs: `SHGetPropertyStoreForWindow` + `PKEY_AppUserModel_ID`, `GetApplicationUserModelId`. Installed web apps of Chrome and Edge carry their own window AUMID (`..._crx_...`), so they become separate apps, which is right. [S] https://github.com/sigoden/window-switcher/blob/main/src/utils/window.rs (Rust, MIT, a good reference for icons and list code; note it sends messages from the hook with a 500 ms timeout, which we should not copy.)

**UWP**: identify by class, not by exe. `ApplicationFrameWindow` hosts a child `Windows.UI.Core.CoreWindow` whose process is the real app. On this build one (cloaked) frame belongs to **explorer.exe**, not ApplicationFrameHost.exe. [M] So "exe == ApplicationFrameHost.exe" is not a reliable test, and the frame's process must never be killed. A live UWP frame was not measured, because activating Calculator from my non-elevated process returned access denied.

**Order**: keep our own most-recently-used list from `EVENT_SYSTEM_FOREGROUND` (out of context, `WINEVENT_SKIPOWNPROCESS`), seeded from z-order at start. Z-order alone puts minimised windows last.

**Activation**, on the UI thread, never in the hook:

```rust
unsafe fn activate(h: HWND) -> bool {
    if IsIconic(h).as_bool() { let _ = ShowWindowAsync(h, SW_RESTORE); }
    let p = GetLastActivePopup(h);
    let t = if IsWindowVisible(p).as_bool() { p } else { h };      // a modal dialog gets the focus, not its disabled owner
    if SetForegroundWindow(t).as_bool() && GetForegroundWindow() == t { return true; }
    SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32); // empty event
    SetForegroundWindow(t).as_bool()
}
```

- Windows allows `SetForegroundWindow` only under listed conditions, one being "the calling process received the last input event". [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow A key that our hook swallowed does not obviously count [B]. The empty mouse event is what PowerToys ships for this. [S] https://github.com/microsoft/PowerToys/blob/main/src/modules/fancyzones/FancyZonesLib/WindowUtils.cpp
- Second fallback, from Chromium: register F22 as a hotkey, inject it, and call `SetForegroundWindow` inside `WM_HOTKEY`. [S] https://chromium.googlesource.com/chromium/src/+/main/ui/base/win/foreground_helper.cc Raymond Chen confirms that `WM_HOTKEY` carries the foreground right: https://devblogs.microsoft.com/oldnewthing/20090226-00/?p=19013 [D]
- My probes could take the foreground freely, but the user had been idle longer than this PC's `ForegroundLockTimeout` of 200,000 ms [M], so that proves nothing about normal use.
- The overlay itself must be `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`, so the old app keeps focus until commit.
- macOS brings all windows of the app forward. Do that with `SetWindowPos(HWND_TOP, SWP_NOACTIVATE|SWP_NOMOVE|SWP_NOSIZE|SWP_ASYNCWINDOWPOS)` from back to front, then `activate` the newest one. Deliberate difference: if all windows of the app are minimised, restore the newest, otherwise nothing visible would happen.

## 3. cmd+backtick

- Key: scan code 0x29 (VK_OEM_3 on US). shift+cmd+backtick goes backwards. [D] https://support.apple.com/en-us/102650
- On the first press snapshot the foreground app's switchable, non-minimised windows (same app key) in z-order. While Command stays down, walk that snapshot; drop it on Command up. Without the snapshot, z-order changes after every step and you only ever toggle between two windows.
- One window: do nothing, swallow the key.
- UWP and packaged browsers fall out of the app key above: the Edge or Firefox package has one process AUMID for all its windows, a UWP app has one AUMID per frame.
- While the switcher overlay is open, backtick means "previous app" instead.
- Tabs of one Explorer window are one window. ctrl+Tab still cycles tabs.

## 4. cmd+Q, cmd+W

### 4.1 Quit

1. Foreground window -> `GA_ROOTOWNER` -> app key. If the foreground window is invisible, the desktop, or on the never-quit list: do nothing.
2. Collect all switchable windows with that key, minimised ones included.
3. For each window that is enabled: `PostMessageW(h, WM_CLOSE, 0, 0)`. If it is **disabled**, a modal dialog is open: do not post, bring its `GetLastActivePopup` forward instead. Closing the owner under its own dialog can crash the app [B].
4. Unsaved-changes prompts then come from the app itself: applications may ask in `WM_CLOSE` before destroying the window. [D] https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-close After 300 ms bring the first new dialog of that app forward.
5. Never escalate to a kill. That is only for Force Quit.

`PostMessage` to a hung window returned in 8 us. [M] Do not use `SendMessage`.

Do **not** implement cmd+Q as injected Alt+F4: it closes one window only, and with no window open it offers to shut down the PC ("If no windows are open, prompt to shutdown", [D] Microsoft list).

Do not use the Restart Manager way (`WM_QUERYENDSESSION`/`WM_ENDSESSION` with `ENDSESSION_CLOSEAPP`): applications are expected to exit on it. [D] https://learn.microsoft.com/en-us/windows/win32/rstmgr/guidelines-for-applications That risks losing work without a prompt.

Special cases:

| App | Do | Why |
|---|---|---|
| Firefox | inject Ctrl+Shift+Q | its own Quit on Windows, `modifiers="accel,shift"`. [S] https://github.com/mozilla-firefox/firefox/blob/main/browser/base/content/browser-sets.inc.xhtml One quit lets it save all windows as one session [B] |
| Blender | inject Ctrl+Q | `wm.quit_blender`. [S] https://github.com/blender/blender/blob/main/scripts/presets/keyconfig/keymap_data/blender_default.py The base cmd->ctrl map already does it |
| Explorer | close all `CabinetWClass` windows, nothing else | the shell lives in the same process |
| Tray apps (chat, G HUB, Claude) | `WM_CLOSE` as usual | they may stay in the tray, as when clicking X. Force Quit can end them |

Never quit or kill: our own process; `explorer.exe` as a process; windows of class `Progman`, `WorkerW`, `Shell_TrayWnd`, `Shell_SecondaryTrayWnd`, `XamlExplorerHostIslandWindow`, `XamlExplorerHostIslandWindow_WASDK`; and the processes SearchHost, StartMenuExperienceHost, ShellExperienceHost, TextInputHost, LockApp, ApplicationFrameHost, sihost, dwm, winlogon, csrss. The first group exists on this PC [M]; none of them passes `switchable`, so the list is a second safety net.

shift+cmd+Q is Log Out on a Mac [D Apple]. It is not in the user's list, so swallow it. It must not act as cmd+Q.

### 4.2 Close

cmd+W should close a tab where there are tabs and the window elsewhere. There is no way to ask an app which it has. Suggested rule: default Ctrl+W, with a table for exceptions:

- Terminals: Ctrl+W deletes a word in shells, so never send it. Windows Terminal: Ctrl+Shift+W. Console windows: `WM_CLOSE`.
- `#32770` dialogs, `ApplicationFrameWindow`, G HUB, Blender and other tab-less apps we meet: `WM_CLOSE`.

Reason for that default: a wrong Ctrl+W usually does nothing, a wrong `WM_CLOSE` closes a whole window of tabs.

## 5. cmd+H and cmd+M

**cmd+M**: `PostMessageW(root, WM_SYSCOMMAND, SC_MINIMIZE, 0)` if the window has `WS_MINIMIZEBOX`; use the root owner when a dialog is in front.

**cmd+H**: minimise all windows of the app and remember them. Do **not** use `SW_HIDE`: a hidden window has no taskbar button, so if our process crashes the user cannot get it back, and apps that track their own visibility get confused [B]. DWM cloaking (`DWMWA_CLOAK`) is only for a process's own windows [B].

```rust
struct Hidden { app: AppKey, windows: Vec<(isize /*hwnd*/, u32 /*pid*/)> }  // only windows that were NOT minimised before
```

- Order: `ShowWindowAsync(h, SW_SHOWMINNOACTIVE)` for the background windows, then activate the next app in the MRU list, then the former foreground window. Otherwise focus jumps to a sibling window that is about to vanish.
- Unhide: when the app is chosen in cmd+Tab, or H is pressed on it there, restore exactly the remembered windows with `SW_SHOWNOACTIVATE`, back to front, then `activate` the newest. Check that HWND and pid still match first, because handles are reused.
- Windows the user minimised with cmd+M stay minimised. That keeps the Mac difference between hide and minimise.
- If the user restores one from the taskbar, drop it from the record (`EVENT_SYSTEM_MINIMIZEEND`).
- Nothing can get lost: after a crash they are ordinary minimised windows.
- option+cmd+H (hide others) is one loop more. Apple documents it; the user did not ask for it.

## 6. Force Quit window (option+cmd+Esc)

**Contents**: the same app list as the switcher (icon, name), plus apps that are hidden or minimised; "(Not responding)" in red; a "Force Quit" button; a confirmation that unsaved changes will be lost; File Explorer listed last with "Relaunch". Topmost, centred on the monitor with the foreground window, refreshes every second, Esc or cmd+W closes it, Return presses the button.

**Hang detection** [M, with my own hanging window]:

- `IsHungAppWindow` became true 4.4 s after I found the window, so about 5 s after it stopped pumping. Microsoft says 5 s, subject to change. [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-ishungappwindow
- 0.2 s later a second top-level window of class **`Ghost`** appeared. It belongs to a process I could not open (dwm.exe [B]). Both the original and the ghost pass the Alt+Tab filter, so the app would be listed twice.
- `user32!HungWindowFromGhostWindow` (exported, undocumented) mapped the ghost to the original correctly. Load it with `GetProcAddress`; if it is missing, skip windows of class `Ghost`. **Never terminate the owner of a `Ghost` window.**
- `GetWindowTextW` on the hung window took 17 us and returned the title. `SendMessageTimeoutW(SMTO_ABORTIFHUNG, 100)` took 112 ms, so do not ask windows for icons on the UI thread. Take icons from the exe or the AUMID.
- `WM_CLOSE` to the hung window was accepted and ignored for over 6 s. `TerminateProcess` worked in 2.6 ms and took window and ghost away.

**Termination**:

1. When building the list, open each owner process with `PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION` and keep the handle. A handle cannot be confused by a reused pid.
2. For UWP use the `CoreWindow` child's process, not the frame's.
3. Refuse if: own pid, on the never-kill list, session differs from ours, or `IsProcessCritical` says yes. [D] https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-isprocesscritical
4. `TerminateProcess(h, 1)`, then wait up to 2 s on the UI-independent worker. It is asynchronous and gives the app no chance to save. [D] https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess
5. Then end surviving descendants that have the same exe path (Toolhelp snapshot, and the child's creation time must be later than the parent's).
6. Several app keys can share one process: killing a browser web app kills the whole browser. If another listed app has the same pid, say so in the confirmation.

**Explorer "Relaunch"**: end the shell process and let winlogon restart it; if no `Shell_TrayWnd` exists after 3 s, start `explorer.exe` ourselves. From an elevated process that would give an elevated shell, so start it through the scheduled task service or a de-elevated token. [B] Live test needed. If this looks too risky for version 1, close only its folder windows.

## 7. Start, Task View, Search, emoji

Our hook swallows the physical Win key, so Windows believes it is up. Injecting a complete chord is clean, and Microsoft documents `SendInput` with a Win chord (its sample sends Win+D). [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput

| Feature | Inject | Documented meaning |
|---|---|---|
| Launchpad key | LWin down, LWin up | "Open or close Start" |
| Mission Control key | LWin+Tab | "Open Task View" |
| cmd+Space | LWin+S | "Open search" (Win+Q is the same) |
| ctrl+cmd+Space | LWin+. (VK_OEM_PERIOD) | "Open emoji panel" |
| cmd+Mission Control (optional) | LWin+D | "Display and hide the desktop"; Apple uses it for Show Desktop |

All from the Microsoft shortcut list above [D]. Not run here, because injection was off limits.

- Send each chord as **one** `SendInput` array so nothing interleaves; the function guarantees that. [D]
- Tag it with our `dwExtraInfo` value and let the hook pass tagged events first thing. `SendInput` from inside the hook calls the hook again.
- Release what is logically down first. For ctrl+cmd+Space: `[LCtrl up, LWin down, '.' down, '.' up, LWin up]`, then `LCtrl down` only if Ctrl is still physically held.
- Start fallbacks if a lone injected Win tap misbehaves: Ctrl+Esc ("Open Start", [D]), or `PostMessage(Shell_TrayWnd, WM_SYSCOMMAND, SC_TASKLIST)`, where `SC_TASKLIST` "Activates the Start menu". [D] https://learn.microsoft.com/en-us/windows/win32/menurc/wm-syscommand
- `ms-search:` is registered here [M] but reserved for internal Windows components: https://iana.org/assignments/uri-schemes/prov/ms-search [D]. Do not depend on it.
- Injected Win events must never include the mask key in the Start case, but every other Win or Alt release needs one (section 10).

## 8. Lock, and the cmd+L problem

### 8.1 ctrl+cmd+Q

Call `LockWorkStation()`. It is asynchronous and only works on the interactive desktop. [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-lockworkstation Win+L cannot be injected instead: injected Win is ignored for it. [R] https://github.com/AlkaidLab/foundation-sunshine/pull/1741

The key-ups for ctrl, cmd and Q then happen on the lock screen, where our hook does not see them. Before the call inject key-ups for every modifier we let through. After `WTS_SESSION_LOCK` and again on `WTS_SESSION_UNLOCK` reset the engine to "everything up".

### 8.2 cmd+L locks the PC

- PowerToys maintainers: Win+L and Ctrl+Alt+Del "can't be overridden by low level hooks". [R] https://github.com/microsoft/PowerToys/issues/4243 Microsoft's Keyboard Manager page lists both as reserved. [D] https://learn.microsoft.com/en-us/windows/powertoys/keyboard-manager
- With Win remapped by a hook, physical Win+L still locks. [R] https://github.com/microsoft/PowerToys/issues/9775
- `DisableLockWorkstation=1` (DWORD, `HKCU\Software\Microsoft\Windows\CurrentVersion\Policies\System`) stops the lock, but two reports then see **Win stuck down** after Win+L, with the remapped key not delivered in one of them. [R] issues 9775 and https://github.com/microsoft/PowerToys/issues/5371 A 2026 comment says the first press now works and only auto-repeat acts as if Win were down. [R] https://github.com/microsoft/PowerToys/pull/45244
- The policy switches off **all** locking, so `LockWorkStation()` would fail too. [R]
- The policy key can only be written by administrators on this PC: `HKCU\...\Policies` grants the user read only. [M] The `System` subkey does not exist now. [M]

Options for the architect:

| Option | Result | Cost |
|---|---|---|
| A. Leave it | cmd+L locks the PC | a Mac reflex locks the machine; tell the user in settings |
| B. Opt-in setting "Let cmd+L go to the address bar" | sets the policy while MacButWindows is on; ctrl+cmd+Q sets it to 0, locks, sets it to 1 after unlock | changes a security policy, needs admin; a crash leaves locking off until our next start; Start > Lock and Win+L stop working |
| C. Scancode Map moving Win to another key | fixes it below the hook | HKLM, reboot, and Win keys are dead whenever our app is not running. Not recommended |

Recommendation: A by default, B as a clearly worded opt-in, off by default, and only after the live test in section 11. With B, after every physical L while Command is held inject `[mask, LWin up]` to clear the stuck Win. The user must be asked: turning off workstation locking weakens security.

## 9. Option characters

### 9.1 Table

Source: Unicode CLDR 42, `keyboards/osx/en-t-k0-osx.xml` ("U.S.", macOS). [D] https://github.com/unicode-org/cldr/blob/release-42/keyboards/osx/en-t-k0-osx.xml
Cross-check with xkeyboard-config `us(mac)`: https://gitlab.freedesktop.org/xkeyboard-config/xkeyboard-config/-/blob/master/symbols/us . All 47 Option entries agree. On Option+Shift 10 of 47 differ (backtick, Y, S, D, F, H, J, L, semicolon, M); xkb calls its own table "slightly improvised" there, so I use CLDR. Those ten rest on one source.

| Key | Scan | Option | | Option+Shift | |
|---|---|---|---|---|---|
| `` ` `` | 29 | `` ` `` **dead** | U+0060 grave accent | `` ` `` | U+0060 grave accent |
| \\ | 2B | « | U+00AB left-pointing double angle quotation mark | » | U+00BB right-pointing double angle quotation mark |
| Space | 39 | (nbsp) | U+00A0 no-break space | (nbsp) | U+00A0 no-break space |
| 1 | 02 | ¡ | U+00A1 inverted exclamation mark | ⁄ | U+2044 fraction slash |
| 2 | 03 | ™ | U+2122 trade mark sign | € | U+20AC euro sign |
| 3 | 04 | £ | U+00A3 pound sign | ‹ | U+2039 single left-pointing angle quotation mark |
| 4 | 05 | ¢ | U+00A2 cent sign | › | U+203A single right-pointing angle quotation mark |
| 5 | 06 | ∞ | U+221E infinity | ﬁ | U+FB01 latin small ligature fi |
| 6 | 07 | § | U+00A7 section sign | ﬂ | U+FB02 latin small ligature fl |
| 7 | 08 | ¶ | U+00B6 pilcrow sign | ‡ | U+2021 double dagger |
| 8 | 09 | • | U+2022 bullet | ° | U+00B0 degree sign |
| 9 | 0A | ª | U+00AA feminine ordinal indicator | · | U+00B7 middle dot |
| 0 | 0B | º | U+00BA masculine ordinal indicator | ‚ | U+201A single low-9 quotation mark |
| - | 0C | – | U+2013 en dash | — | U+2014 em dash |
| = | 0D | ≠ | U+2260 not equal to | ± | U+00B1 plus-minus sign |
| Q | 10 | œ | U+0153 latin small ligature oe | Œ | U+0152 latin capital ligature oe |
| W | 11 | ∑ | U+2211 n-ary summation | „ | U+201E double low-9 quotation mark |
| E | 12 | ´ **dead** | U+00B4 acute accent | ´ | U+00B4 acute accent |
| R | 13 | ® | U+00AE registered sign | ‰ | U+2030 per mille sign |
| T | 14 | † | U+2020 dagger | ˇ | U+02C7 caron |
| Y | 15 | ¥ | U+00A5 yen sign | Á | U+00C1 latin capital letter a with acute |
| U | 16 | ¨ **dead** | U+00A8 diaeresis | ¨ | U+00A8 diaeresis |
| I | 17 | ˆ **dead** | U+02C6 modifier letter circumflex accent | ˆ | U+02C6 modifier letter circumflex accent |
| O | 18 | ø | U+00F8 latin small letter o with stroke | Ø | U+00D8 latin capital letter o with stroke |
| P | 19 | π | U+03C0 greek small letter pi | ∏ | U+220F n-ary product |
| [ | 1A | “ | U+201C left double quotation mark | ” | U+201D right double quotation mark |
| ] | 1B | ‘ | U+2018 left single quotation mark | ’ | U+2019 right single quotation mark |
| A | 1E | å | U+00E5 latin small letter a with ring above | Å | U+00C5 latin capital letter a with ring above |
| S | 1F | ß | U+00DF latin small letter sharp s | Í | U+00CD latin capital letter i with acute |
| D | 20 | ∂ | U+2202 partial differential | Î | U+00CE latin capital letter i with circumflex |
| F | 21 | ƒ | U+0192 latin small letter f with hook | Ï | U+00CF latin capital letter i with diaeresis |
| G | 22 | © | U+00A9 copyright sign | ˝ | U+02DD double acute accent |
| H | 23 | ˙ | U+02D9 dot above | Ó | U+00D3 latin capital letter o with acute |
| J | 24 | ∆ | U+2206 increment | Ô | U+00D4 latin capital letter o with circumflex |
| K | 25 | ˚ | U+02DA ring above | (Apple logo) | U+F8FF private use (apple logo) |
| L | 26 | ¬ | U+00AC not sign | Ò | U+00D2 latin capital letter o with grave |
| ; | 27 | … | U+2026 horizontal ellipsis | Ú | U+00DA latin capital letter u with acute |
| ' | 28 | æ | U+00E6 latin small letter ae | Æ | U+00C6 latin capital letter ae |
| Z | 2C | Ω | U+03A9 greek capital letter omega | ¸ | U+00B8 cedilla |
| X | 2D | ≈ | U+2248 almost equal to | ˛ | U+02DB ogonek |
| C | 2E | ç | U+00E7 latin small letter c with cedilla | Ç | U+00C7 latin capital letter c with cedilla |
| V | 2F | √ | U+221A square root | ◊ | U+25CA lozenge |
| B | 30 | ∫ | U+222B integral | ı | U+0131 latin small letter dotless i |
| N | 31 | ˜ **dead** | U+02DC small tilde | ˜ | U+02DC small tilde |
| M | 32 | µ | U+00B5 micro sign | Â | U+00C2 latin capital letter a with circumflex |
| , | 33 | ≤ | U+2264 less-than or equal to | ¯ | U+00AF macron |
| . | 34 | ≥ | U+2265 greater-than or equal to | ˘ | U+02D8 breve |
| / | 35 | ÷ | U+00F7 division sign | ¿ | U+00BF inverted question mark |
Caps Lock with Option (no Shift) changes only these: Q Œ, Y Á, O Ø, P ∏, A Å, S Í, D Î, F Ï, H Ó, J Ô, L Ò, ' Æ, C Ç, B ı, M Â. Everything else stays as in the Option column. [D] same CLDR file.

U+F8FF (Apple logo) is a private-use character and has no glyph in Windows fonts [B]. Send it anyway for fidelity, it shows as a box.
Option+Space gives a no-break space, as on a Mac. It is invisible and breaks source code when typed by accident, and it takes the place of Alt+Space (window menu). Faithful to "as on the US Mac layout", but worth one line in settings.
All characters are in the BMP, so one UTF-16 unit each.

### 9.2 The five dead keys

Dead only with Option alone (or Option+Caps Lock). With Option+Shift the same keys type the bare accent at once (`transform="no"` in CLDR).

| Keys | Accent when alone | Composes with | Result |
|---|---|---|---|
| option+backtick | U+0060 grave | a A e E i I o O u U | à À è È ì Ì ò Ò ù Ù |
| option+E | U+00B4 acute | a A e E i I o O u U | á Á é É í Í ó Ó ú Ú |
| option+U | U+00A8 diaeresis | a A e E i I o O u U y Y | ä Ä ë Ë ï Ï ö Ö ü Ü ÿ Ÿ |
| option+I | U+02C6 circumflex | a A e E i I o O u U | â Â ê Ê î Î ô Ô û Û |
| option+N | U+02DC small tilde | a A n N o O | ã Ã ñ Ñ õ Õ |

48 letter compositions plus Space for each accent. All 48 equal the Unicode NFC composition of base + combining mark. [M]

### 9.3 Rules after a dead key

| Next key | Output | Source |
|---|---|---|
| letter in the table | composed letter | CLDR |
| Space | the accent alone | CLDR |
| any other character | accent, then that character | Apple TN2056: "we get [accent] alone, followed by whatever that second key generates". [D] https://developer.apple.com/library/archive/technotes/tn2056/_index.html |
| another dead key | first accent typed, second one pending | follows from TN2056 |
| Backspace, Esc | cancel, type nothing | Backspace: "diacritic should go away, leaving no trace" [R] https://bugzilla.mozilla.org/show_bug.cgi?id=233087 ; Esc is [B] |
| arrows, Return, Tab | accent, then the key | [B] |
| cmd or ctrl chord, mouse click, focus change | drop the accent | click: [R] https://developer.blender.org/T62456 (seen only in a search summary, the page refused my request); rest [B] |
| Shift, Option, Caps Lock | keep waiting | needed for option+E, shift+E |

`optengine.rs` implements this as pure logic. Ten unit tests pass. [M] macOS shows the pending accent highlighted. Windows has no safe way to do that from outside (typing the accent and then sending Backspace disturbs undo and autocomplete), so leave it out.

### 9.4 Typing the character

`SendInput` with `KEYEVENTF_UNICODE`, `wVk = 0`, `wScan = code unit`, down and up. The app gets `VK_PACKET`, and `TranslateMessage` turns that into `WM_CHAR`. [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-keybdinput

- **Alt and Ctrl must be logically up.** With Alt down the packet arrives as a system key and ends up as a menu mnemonic or a beep [B]. PowerToys releases held modifiers before sending text "to prevent Ctrl+text corruption". [S] https://github.com/microsoft/PowerToys/blob/8304b13d74db6c51168297d46a7842823c706a26/src/modules/keyboardmanager/KeyboardManagerEngineLibrary/KeyboardEventHandlers.cpp
- Sequence for option+shift+2: `[mask down, mask up, LAlt up, U+20AC down, U+20AC up, LAlt down]`, all in one call, and `LAlt down` only if Option is still physically held. Shift can stay down.
- PowerToys chooses **not** to press the modifiers again, because after an injected key-up `GetAsyncKeyState` no longer shows whether the user still holds the key. Our hook tracks physical state itself, so it can decide correctly. Never use `GetAsyncKeyState` for this.
- Swallow the original key-down and its key-up. Auto-repeat works by itself.
- Apps that read raw input or scan codes (games, some remote desktops and VMs) may ignore `VK_PACKET`. [B]

### 9.5 Alt menu activation

A lone Alt press activates the menu bar: `DefWindowProc` sends `SC_KEYMENU` when Alt is released. [D] https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-syskeyup When the hook swallows the key between Alt down and Alt up, Windows sees a lone Alt. The usual cure is to inject a key with no function before the Alt or Win release. AutoHotkey documents the technique and names `vkE8` (unassigned) and `vkFF` as good choices. [D] https://www.autohotkey.com/docs/v2/lib/A_MenuMaskKey.htm

Two designs:

1. **Pass Option down as Alt at once, mask on release (recommended).** option+click, option+drag and option+wheel keep working, because apps see Alt while the mouse is used. Before every physical Option key-up inject the mask key, even if nothing else was pressed: on a Mac a lone Option does nothing.
2. Hold Alt back until a key needs it. Cleaner for typing, but option+click breaks unless a mouse hook is added.

Consequence of either: tapping Alt no longer opens menus or Office key tips. F10 "Activate the Menu bar in the active app" still does. [D] Microsoft list. The setting "Use F1, F2, etc. as standard function keys" decides whether F10 is reachable directly.

Keys not in the table pass with real Alt, so Alt+F4, Alt+Enter, Alt+Tab, Alt+Esc, Alt+arrows (before text navigation maps them) and Alt+numpad codes keep working. Numpad slash is scan 0x35 **extended**; the table must only match the non-extended 0x35.

### 9.6 Apps that need Alt+letter

Blender (open on this PC), Photoshop, VS Code, Office key tips and menu mnemonics use Alt+letter. With option characters on, option+G in Blender types a copyright sign instead of clearing the location. On a Mac an app gets both the key code and the character; on Windows our replacement removes the key.

Per-app exclusions are off the table by user decision. What remains:

- A global setting **"Option types special characters: both keys / left only / off"**. "Left only" makes the right Option a plain Windows Alt. Default both, as on a Mac.
- A small built-in rule, not user-configurable, like the terminal rule: in Blender windows (class `GHOST_WindowClass` [M]) Option+key passes as Alt. This is close to the "no exclusions" decision, so ask the user.

### 9.7 AltGr

The US layout has no AltGr: right Option is plain Alt. On layouts that do, Windows adds a fake left Ctrl before right Alt, and releasing it carelessly breaks AltGr; PowerToys has special code for that. [S] same file as above. Key the table by scan code for the US layout, and switch the feature off if the active layout is not 00000409.

## 10. Rules shared by all injected chords

1. Our events carry a private `dwExtraInfo` tag. The hook returns `CallNextHookEx` for them before any other work.
2. The hook keeps two sets: **physical** (what the user holds) and **logical** (what we let the system see). Each chord is a diff: release the logical modifiers that do not belong, press the ones needed, key down, key up, undo, all in one `SendInput`.
3. When a Win or Alt release would otherwise be "alone", put the mask key before it. Exception: the deliberate Start tap.
4. Elevation: `SendInput` and window messages reach only processes of equal or lower integrity. [D] SendInput page. Without the scheduled-task start, none of these shortcuts work in elevated windows, and `SendInput` does not report why.
5. Programs started from our elevated process inherit elevation. Launch through the shell's own `IShellDispatch2::ShellExecute`. [D] https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643
6. While the app is off, only the ctrl+option+cmd+Esc chord is recognised and every other event passes untouched, Win key included.

### cmd+comma

| App | Action | Source |
|---|---|---|
| Default | Ctrl+, | the cmd->ctrl map |
| VS Code | Ctrl+, | `KeyMod.CtrlCmd \| KeyCode.Comma` [S] https://github.com/microsoft/vscode/blob/main/src/vs/workbench/contrib/preferences/browser/preferences.contribution.ts |
| Windows Terminal | Ctrl+, | [D] https://learn.microsoft.com/en-us/windows/terminal/customize-settings/actions |
| Blender | Ctrl+, | `screen.userpref_show` [S] keymap file above |
| Firefox | run the window's own exe with `about:preferences`, de-elevated | the settings key exists only as `key_preferencesCmdMac` [S] file above; the launch is [B] |
| Chrome, Edge | open a new tab, type `chrome://settings` or `edge://settings`, Return | Google lists a settings shortcut for the Mac only [D] https://support.google.com/chrome/answer/157179 ; the typing trick is [B] |
| Explorer | folder options: `rundll32.exe shell32.dll,Options_RunDLL 0` | [B] |
| Anything else | Ctrl+, does nothing if unsupported | "where supported" is what the user asked for |

## 11. Live tests that need the user

1. Physical cmd+L with the hook running: does it lock? With option B, is Win stuck afterwards, and does `[mask, LWin up]` clear it?
2. cmd+Tab: is `SetForegroundWindow` accepted right after a swallowed key while typing in another app? Are the mouse and F22 fallbacks needed? Also with an elevated window in front.
3. Do the injected Win chords open Start, Task View, Search and the emoji panel while Command is still physically down, and does nothing open when Command is released?
4. option+click and option+drag in Blender, Alt masking in Firefox, VS Code, Office and Explorer (no menu, no key tips).
5. option+E, E in Notepad, Windows Terminal, Firefox, VS Code, Word.
6. Return in Explorer: list, desktop, rename box, search box, classic context menu.
7. Lock with ctrl+cmd+Q, unlock: no stuck modifiers.
8. A UWP window: app key, cmd+backtick, cmd+Q, Force Quit target process.
9. Relaunching Explorer from Force Quit.

## 12. What my probes did on this PC

They opened three Explorer windows, one file dialog and one small hanging window, all mine, all closed again. The Explorer windows and the dialog took the foreground for a few seconds although I asked for no activation; later runs only started after two minutes without user input. One run left a hidden Explorer frame as the foreground window, and I gave the focus back to Firefox. No keys or clicks were injected, no global hook was installed, nothing was changed in the registry or settings.
