# App shell and UI: research notes for MacButWindows

Date 2026-12-27. PC: Windows 11 build 26300, rustc 1.101.0, 3440x1440 at 125 % scaling (120 dpi), RTX 5070 Ti, WebView2 159.0.4402.78.

Labels: **[M]** measured here today. **[D url]** documented. **[B]** believed, not verified. Anything that needs administrator rights was NOT run, so every elevated behaviour is [D] or [B] unless it says [M].

Prototypes (all mine, safe to rerun, no hooks, no input injection):
- `scratchpad/app-proto/` (workspace: `measure`, `baseline`, `egui_ui`, `slint_ui`, `one_exe`, `web_ui`, `crash`, `ipc`, `unelev`; `task.ps1`, `uia.ps1`, `imports.py`; built exes in `bin/`, screenshots in `shots/`)
- `scratchpad/app-proto-core/core_engine/` (pure key engine with table tests and a property test)
- `scratchpad/app-proto-reactor/reactor_ui/` (WinUI 3 through windows-reactor)

---

## 1. Decisions in short

1. **UI toolkit: Slint 1.19.1, winit backend, software renderer only.** Settings window looked right in light and dark, text crisp at 100/125/200 %, exposes switches to UI Automation, 5 MB private memory, about 0.1 s to first picture. Runner-up: egui/eframe 0.38.1.
2. **One exe, several roles by argument.** `MacButWindows.exe` = guard, `--engine` = resident, `--ui <page>` = short-lived window, `--install` / `--uninstall` = elevated helper. The resident role inside the full exe costs 1.2 MB private [M], so there is no memory reason for a second exe, and versions can never mismatch.
3. **Three trust zones.** Guard + engine elevated (when the user turned that on), UI always unelevated, installer elevated for a second only.
4. **A guard process** restarts the engine after a crash or hang and releases stuck modifiers. In the drill: crash noticed in 1.4 to 22 ms, hang in about 1.4 s, new child running 5 to 36 ms later [M].
5. **Config is one TOML file in the user's profile; the engine is the only writer**, and it does all file writes while impersonating the desktop user, so the elevated process never writes with admin rights into a folder a normal program controls.
6. **Install to `C:\Program Files\MacButWindows\`** before a task is ever registered. The task runs that literal path with a fixed argument.
7. **Key engine = a crate with no Windows types.** A 60-line sketch plus one property test found two real stuck-key bugs in seconds (section 12).

---

## 2. UI toolkit comparison

### 2.1 Measured [M]

Same mock settings page (sidebar with 8 icons, 3 cards, 5 switches, chord button, wrapped text), 760x520 logical, 950x650 physical pixels at 125 %. Window opened without activation. "First content" = time from CreateProcess until PrintWindow returns more than 24 distinct colours. Memory summed over the whole process tree, after settling. Other agents were compiling on this PC at the same time, so treat times as rough and the ranking as solid.

| Prototype | Exe size | Private working set | Commit | First content, median of 12 (min to max) | Idle CPU per 10 s | Processes |
|---|---|---|---|---|---|---|
| **Slint, software renderer** (`one_exe`, opt "s", static CRT) | 8.85 MB | **4.7 to 5.1 MB** | 5.5 to 5.9 MB | **110 ms** (44 to 159) | 0 | 1 |
| Slint, software, opt 3 | 10.29 MB | 5.1 MB | 5.9 MB | 64 ms (45 to 164, 8 runs) | 0 | 1 |
| Slint, FemtoVG (OpenGL) (`slint_ui`, both renderers) | 11.02 MB | 42.6 MB | 78 MB | 212 ms (182 to 621) | 0 | 1 |
| egui/eframe, glow | 4.62 MB | 39 to 44 MB | 74 to 78 MB | 232 ms (184 to 518) | 0 | 1 |
| WebView2 through windows-webview | 0.17 MB | 68.5 MB | 156 MB | 409 ms (305 to 488) | 47 ms | 7 |
| WinUI 3 through windows-reactor (5 switches only, simpler page) | 1.73 MB + shared runtime | 29.3 MB | 87 MB | 318 ms (264 to 530) | 0 | 1 |
| Resident skeleton, windows-sys only, no UI linked | 0.14 MB | **0.9 MB** | 1.3 MB | none | 0 | 1 |
| Resident role inside the full Slint exe | 8.85 MB | **1.2 MB** | 1.8 MB | none | 0 | 1 |

- First start after a build is much slower: 1.2 to 5.4 s was seen on the very first run of a new exe. [B] cause: Defender scanning a new unsigned file. Expect it once after each update.
- The 35+ MB of the OpenGL variants is the graphics driver, not the toolkit: the same Slint UI needs 5 MB without it.

### 2.2 Text and look [M]

Magnified crops: `app-proto/shots/crop_dark.png` (top to bottom: egui, Slint FemtoVG, Slint software, WebView2). Whole windows: `shots/slint_final_dark.png`, `slint_scale_1.png`, `slint_scale_2.png`, `egui_dark.png`, `web_dark.png`.

- Slint and egui draw greyscale antialiased text, WebView2 uses ClearType. All are readable at 125 %. Slint software at 100 % (hardest case) is still clean.
- egui default text colours are low contrast; needs explicit colours.
- **Modifier glyphs:** Segoe UI and Segoe UI Variable do NOT contain ⌃ ⌥ ⇧ ⌘ ⎋ ⌫ ⏏. `seguisym.ttf` (Segoe UI Symbol) contains all of them [M, cmap parsed]. Automatic fallback failed in both toolkits (boxes or missing glyphs). Set `font-family: "Segoe UI Symbol"` on every text that shows a chord; that fixed it (`shots/crop_chord.png`). ⌃ sits high in that font, so drawing the four modifiers as small `Path`s is nicer if there is time.
- "Segoe Fluent Icons" (`SegoeIcons.ttf`) works for sidebar icons and ships with Windows 11. Do not bundle Apple's SF fonts or icons (licence).

### 2.3 Accessibility [M]

UI Automation tree read with `uia.ps1`:

| Toolkit | Elements | Switch exposed as | Sidebar row |
|---|---|---|---|
| Slint | 40 | Button + Toggle pattern + name | ListItem + SelectionItem (correct) |
| egui | 26 | Button + Toggle pattern + name | ListItem + Toggle (my choice of `selected` info) |
| WebView2 | 40 | Button + Toggle, name joined with subtitle | needs ARIA roles |
| iced 0.14 | not tested | no accesskit in the dependency list of `iced` or `iced_winit` 0.14.0 [M, crates.io] | none |

In Slint set `accessible-role: none` on the icon glyph texts, otherwise a screen reader reads a private-use character.

### 2.4 Health and licence [M from crates.io / GitHub API on 2026-12-27]

| Crate | Version (date) | MSRV | Licence | Crates in tree (Windows) | Verdict |
|---|---|---|---|---|---|
| slint | 1.19.1 (2026-11-24) | 1.95 | GPL-3.0 OR **Royalty-free 2.0** OR paid | 233 | **pick** |
| eframe | 0.38.1 (2026-12-15) | 1.95 | MIT OR Apache-2.0 | 111 | runner-up; API breaks every 1 to 2 months |
| iced | 0.14.0 (2025-12-07) | 1.88 | MIT | not built | out: no upstream accessibility, one release in a year |
| windows-reactor | 0.101.0 (2026-11-30) | 1.95 | MIT OR Apache-2.0 | 12 | out for now: readme says preview; open issues where a bad value aborts the process (#5551) and a crash on close with ContentDialog + TitleBar (#5440); Fluent look; needs Windows App Runtime 2.6.4+ (this PC has 2.7.2) or a staged runtime |
| windows-webview | 0.101.0 | 1.95 | MIT OR Apache-2.0 | 15 | possible for rich Quick Look content; heavier, 7 processes, web attack surface |
| windows-rs + Direct2D by hand | windows 0.62.2 / 0.101 | 1.85 | MIT OR Apache-2.0 | small | right for the screenshot overlay; for settings it means writing every control, focus, text field and UIA provider |
| windows-ui (Direct2D toolkit in the windows-rs repo) | not on crates.io in this form (0.23.0 there is an unrelated 2022 crate) | | | | watch, do not use |

Every prototype built without errors on rustc 1.101 [M]. GitHub stars and activity: egui 33k, Slint 25k, iced 32k; all pushed within the last two weeks.

**Slint licence duty:** under Royalty-free 2.0 a desktop app must either show the `AboutSlint` widget in an About screen reachable from the top-level menu, or show the badge on a public web page [D: licence file inside the crate, `LICENSES/LicenseRef-Slint-Royalty-free-2.0.md`]. Put `AboutSlint` in the About page. The rest of the tree is MIT/Apache/BSD/Zlib/ISC/Unicode/BSL [M]. Keep the project's own code MIT, and generate a third-party notice file with `cargo about`.

**Slint software renderer limits** [D https://docs.slint.dev/latest/docs/slint/guide/backends-and-renderers/backends_and_renderers/]: no drop shadows, no rotation or scaling, no `clip: true` with rounded corners, no text outline. The mock used none of these. Use a 1 px border instead of shadows. The docs also say text is limited to western scripts, fine here (UI in English); file names in Quick Look may contain other scripts, so test that or use DirectWrite there.

### 2.5 Slint setup that worked [M]

```toml
[dependencies]
slint = { version = "1.19.1", default-features = false, features = [
  "std", "compat-1-2", "backend-winit", "renderer-software", "accessibility", "unstable-winit-030"] }
[build-dependencies]
slint-build = "1.19.1"      # .slint files in ui/, compiled in build.rs
[dev-dependencies]
i-slint-backend-testing = "=1.19.1"   # headless UI tests, must match exactly
```
```rust
slint::BackendSelector::new()
    .backend_name("winit".into()).renderer_name("software".into())
    .with_winit_window_attributes_hook(|a| a.with_theme(Some(theme)))  // dark title bar
    .select()?;
```
- `unstable-winit-030` is an unstable feature name: pin `slint = "=1.19.1"`.
- Omit `renderer-skia` (it downloads prebuilt binaries) and FemtoVG.
- Omit Slint's `system-tray` feature: the tray lives in the engine role, which must not start Slint.
- Theme: read `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme` (this PC: 0 = dark for apps and system [M]) and update on `WM_SETTINGCHANGE` "ImmersiveColorSet".

---

## 3. Processes and threads

```
Task Scheduler at logon (highest) or a double click
└─ MacButWindows.exe               GUARD   ~1 MB. single instance, starts/restarts engine, releases keys after a crash
   └─ MacButWindows.exe --engine   ENGINE  ~1.2 MB skeleton. tray, hook, actions, pipe, config
        (parent process set to Explorer = normal rights)
        └─ MacButWindows.exe --ui settings | force-quit | quick-look   UI ~5 MB while open, exits when closed
MacButWindows.exe --install | --uninstall   started with "runas", elevated, exits
```

Engine threads:

| Thread | Does | Must not |
|---|---|---|
| main | hidden top-level window: tray icon, menu, TaskbarCreated, power, session and theme messages | touch the hook (a menu blocks this thread while open) |
| hook | installs WH_KEYBOARD_LL, message loop, runs the pure engine, SendInput. `THREAD_PRIORITY_TIME_CRITICAL`, 256 KB stack is fine | allocate, lock, log, do COM, call into other windows, wait |
| actions | everything slow: close, minimize, UIA, launch UI, screenshots | block the hook; receives small `Copy` commands through a bounded channel with `try_send` |
| ipc | pipe server | run commands not in the enum |
| log | writes the log under user impersonation | see section 8 |

Why the hook needs its own thread [D https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc]: the hook is called by sending a message to the installing thread, which needs a message loop; Microsoft recommends a dedicated thread that hands work to a worker. The time limit is at most 1000 ms, and after a timeout "the hook is silently removed" and the app cannot find out.

Passing new rules to the hook thread: `PostThreadMessageW(hook_tid, WM_APP + 1, 0, Box::into_raw(rules))`. The thread owns its rules, so no lock and no arc-swap. Swap only when no key is held, or run the engine's release path first.

### Off state
Recommended meaning of off: **unhook completely** and register `RegisterHotKey(MOD_CONTROL|MOD_ALT|MOD_WIN|MOD_NOREPEAT, VK_ESCAPE)` on the hook thread. On: unregister it, install the hook, and let the engine recognise the same physical chord. Then off truly means the keyboard is untouched.
- Registering ctrl+alt+win+esc succeeded here, so nothing else owns it [M; registered and released at once]. Microsoft reserves Windows-key hotkeys for the system [D RegisterHotKey page], so keep the failure path: if registration fails, keep a pass-through hook that only watches for the chord.
- Physical ctrl+option+cmd+Esc is ctrl+alt+win+esc to an unhooked Windows, so the same chord works in both states.
- Off is a pause: I suggest NOT persisting it (always on after sign-in). Architect's call.

---

## 4. Crash safety: the keyboard is never left broken

Failure cases and answers:

| Case | What happens without care | Answer |
|---|---|---|
| Engine crashes while an injected Ctrl or Shift is down | the modifier stays down for all apps | guard sends key-ups for all 8 modifiers that `GetAsyncKeyState` says are down |
| Hook thread hangs | every key waits up to 1 s, then the hook is dropped silently | heartbeat, guard kills and restarts |
| Hook removed silently, process fine | shortcuts stop | hook watchdog (below) |
| Lock, UAC desktop, sleep, fast user switch | key-ups are never seen, state goes stale | on WTS lock/unlock, `PBT_APMRESUMEAUTOMATIC` and desktop switch: reset the engine, release injected keys, reinstall the hook |
| Crash loop | keyboard flickers between modes | 3 abnormal exits in 60 s: guard stops, keyboard is plain Windows, one message to the user |
| Guard dies | engine unsupervised | engine waits on the guard's handle and shuts down cleanly |

### Drill results [M] (`crash` prototype; cleanup only bumped a counter)

| Fault in the child | Exit code | Cleanup that ran in the child | Guard noticed after | New child in main after |
|---|---|---|---|---|
| panic inside an `extern "system"` callback | 0xC0000409 | panic hook yes, exception filter no | 1.5 ms (7.7 ms in the other mode) | 5.5 to 19 ms |
| access violation | 0xC0000005 | exception filter yes when set | 1.4 to 3.0 ms | 5.3 to 5.6 ms |
| stack overflow | 0xC00000FD | exception filter yes, with `SetThreadStackGuarantee(32 KB)` | 2.9 ms | 5.3 to 5.8 ms |
| hang (sleep in the message handler) | killed by guard | none | 1412 to 1425 ms (250 ms beat, 1.5 s limit) | 7 to 33 ms |
| `abort()` (fail-fast) | 0xC0000409 | **none, not even the exception filter** | 7.5 to 22 ms | 25 to 36 ms |

Conclusion: in-process cleanup cannot be complete (fail-fast skips it). The guard is the one reliable place. Keep in-process cleanup as a fast extra.

Pattern:
```rust
// engine start-up
unsafe { SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS); SetUnhandledExceptionFilter(Some(filter)); }
std::panic::set_hook(Box::new(|info| {           // runs with panic=abort too [D https://doc.rust-lang.org/std/panic/fn.set_hook.html]
    release_injected_modifiers();                // fixed array + SendInput, no allocation
    note_crash(info.location());                 // file:line only, never the payload
    unsafe { TerminateProcess(GetCurrentProcess(), EXIT_CRASH) };
}));
// hook thread: SetTimer(hwnd, BEAT, 250); on WM_TIMER store QueryUnbiasedInterruptTimePrecise() in a shared section
// guard loop: WaitForSingleObject(engine, 250); if now - beat > 1.5 s on two checks in a row: TerminateProcess
```
- Use unbiased time, so sleep does not look like a hang.
- `panic = "abort"` in release: one recovery path for everything.
- Engine exit codes: 0 = user quit (guard exits), 10 = restart wanted, anything else = crash.
- Releasing a stuck Win key: tap an unassigned key (VK 0xE8) before the Win key-up so Start does not open [B].
- Crash dumps can contain typed text. Call `WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP)` [D https://learn.microsoft.com/en-us/windows/win32/api/werapi/nf-werapi-wersetflags] and never write own dumps.

### Hook watchdog
Raw Input keyboard sink (`RIDEV_INPUTSINK`) on the actions thread that only counts events and never reads the key code. If it counts several key events while the hook counted none, unhook and hook again. [B] whether raw input still arrives for keys the hook swallowed does not matter for this test. Also reinstall at unlock and resume. See hook.md for hook details.

---

## 5. Elevation and what must stay unelevated

UAC state here [M]: EnableLUA 1, ConsentPromptBehaviorAdmin 5, prompt on secure desktop, `TypeOfAdminApprovalMode` 1 = classic mode.

**Everything the elevated engine starts is elevated too.** So the engine never starts an app itself: not for cmd+comma, Search, Quick Look, Force Quit, or opening a folder. All launches go through one function `spawn_as_desktop_user`:

```rust
// Works [M] from a normal process: child parent = Explorer, integrity 0x2000 (medium). From an elevated one: [D] below.
GetWindowThreadProcessId(GetShellWindow(), &mut pid);                 // null if Explorer is not running: do not launch, never fall back to elevated
let shell = OpenProcess(PROCESS_CREATE_PROCESS | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, &shell ...);
CreateProcessW(own_exe_absolute, "--ui settings", ..., EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT, user_env_block, ...);
```
Sources: https://devblogs.microsoft.com/oldnewthing/20190425-00/?p=102443 and https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643. If UAC is switched off, Explorer itself is elevated and so is the child (https://devblogs.microsoft.com/oldnewthing/20150618-00/?p=45351).

**File work as the user** [M at normal rights]: open the shell's token with `TOKEN_QUERY|TOKEN_DUPLICATE|TOKEN_IMPERSONATE`, `DuplicateTokenEx(SecurityImpersonation)`, `SetThreadToken` on the one thread that writes, `RevertToSelf` after. `SHGetKnownFolderPath(FOLDERID_RoamingAppData, 0, token)` accepts the same token [M]. Use this for config, logs and screenshots. Reason: an elevated process that writes into a folder the user controls can be redirected with a junction to overwrite system files. Second belt: `SetProcessMitigationPolicy(ProcessRedirectionTrustPolicy)` in enforce mode makes the process refuse junctions made by non-admins [D https://www.microsoft.com/en-us/msrc/blog/2025/06/redirectionguard-mitigating-unsafe-junction-traversal-in-windows].

Other rules for the elevated process:
- The user can set variables in `HKCU\Environment`, and elevated tasks inherit them. This is a known UAC bypass (SilentCleanup and `%windir%`) [D https://tyranidslair.blogspot.com/2017/05/exploiting-environment-variables-in.html]. Never read PATH, TEMP, WINDIR, APPDATA or ProgramFiles from the environment. Use `GetSystemDirectoryW` and `SHGetKnownFolderPath`, and absolute paths in every launch.
- Load DLLs only from System32: linker flag `/DEPENDENTLOADFLAG:0x800` (worked [M]) plus `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`.
- COM: an elevated process ignores per-user COM registrations [D https://learn.microsoft.com/en-us/windows/win32/com/the-com-elevation-moniker], so HKCU hijacks do not reach it. Still keep file parsing (Quick Look) out of it.

**Administrator protection** [D https://learn.microsoft.com/en-us/windows/security/application-security/application-control/administrator-protection/]: a newer UAC mode, off by default and off here [M]. There the elevated process runs as a separate hidden account with its own profile, and each elevation needs Windows Hello. If the user ever turns it on, the logon task and "same user" checks may break. At start: read `HKLM\...\Policies\System\TypeOfAdminApprovalMode`; if 2, show a note in settings. Using the shell's token for paths already avoids the wrong-profile problem.

---

## 6. Local IPC (named pipe)

Engine = server, UI = client. Newline-delimited JSON (serde_json), at most 64 KB per message, version field in every message. Round trip 5.5 to 7.6 µs median, 25 µs p99 [M].

```rust
let name = format!(r"\\.\pipe\MacButWindows.{session_id}");
let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;{user_sid})S:(ML;;NW;;;ME)");
CreateNamedPipeW(name, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                 PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 4, 65536, 65536, 0, &sa);
```
All [M]: `FIRST_PIPE_INSTANCE` made a second creator fail with error 5; with mask `0x12019b` (read + write without FILE_CREATE_PIPE_INSTANCE) a normal Rust `OpenOptions().read(true).write(true)` client connects, and a second instance created with only the user's rights is refused with error 5; `GetNamedPipeClientProcessId` works. The mask matters because generic write includes the right to create pipe instances, and the default descriptor gives Everyone read access [D https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights]. [B] an elevated server with a default descriptor would refuse the unelevated UI, so the explicit descriptor is required, not optional.

Design rule: **any program running as the user can talk to this pipe, so no message may give it more power than it already has.** Checking the client's exe path adds little, because such a program can inject into our UI.

```rust
enum Request { Hello { v: u32 }, GetState, SetEnabled(bool), SetConfig(Config), RecordChord { ms: u16 }, CancelRecord,
               DisableStartAtLogin, Quit }
enum Event   { State { enabled, elevated, version, config, warnings }, Chord(String), Error { code } }
```
Never add: run a program, kill a process by id, type text, give a file path, stream raw keys.
- Force Quit: the UI ends processes with its own rights and says so when an app runs as administrator. Do not offer "kill pid" from the elevated engine.
- Shortcut recorder: the hook swallows Command chords, so the UI cannot see them itself; the engine records. Return one finished chord only, only while the client's process owns the foreground window, only if it contains ctrl/option/command or an F-key, for at most 10 s, Esc cancels. That way the pipe is not a keylogger. When the engine is not running, fall back to Slint key events and warn that Windows may react.

Single instance: `CreateMutexW("Local\\MacButWindows.guard")`, second creator sees ERROR_ALREADY_EXISTS [M]. [B] an unelevated second start against an elevated first one can get ACCESS_DENIED instead: treat it the same. A second start opens the settings window and exits.

---

## 7. Tray icon

Write it directly with `Shell_NotifyIconW` (about 150 lines) in the engine's main thread. The `tray-icon` crate 0.29.0 (MIT/Apache) handles Explorer restarts and elevation correctly too [M, source read: `ChangeWindowMessageFilterEx` and re-add], but it brings muda and does not use version 4 messages.

Rules:
- Window must be a real hidden top-level window (`WS_POPUP`, `WS_EX_TOOLWINDOW`, never shown). A message-only window "does not receive broadcast messages" [D https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features], so it would miss TaskbarCreated.
- `RegisterWindowMessageW("TaskbarCreated")`, and because the engine is elevated: `ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, null)`. Both tray-icon and Slint do this for exactly this reason [M, source]. Also allow the icon's own callback message to be safe.
- TaskbarCreated also arrives when the primary display's DPI changes [D https://learn.microsoft.com/en-us/windows/win32/shell/taskbar], when the icon may still exist: call NIM_DELETE (ignore errors), then NIM_ADD, then NIM_SETVERSION(4). Reload the icon at the new size.
- At logon the taskbar may not exist yet: if NIM_ADD fails, wait for TaskbarCreated and retry every 2 s for a minute.
- Version 4 messages: `LOWORD(lParam)` = event, `HIWORD(lParam)` = icon id, `wParam` = position [D https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ns-shellapi-notifyicondataw]. Toggle on `NIN_SELECT` and `NIN_KEYSELECT`, menu on `WM_CONTEXTMENU`. Set `NIF_SHOWTIP`, otherwise version 4 hides the tooltip.
- `NIN_KEYSELECT` can arrive twice for Enter [B]: ignore a repeat within 200 ms.
- Do not use `NIF_GUID`: the GUID is tied to the exe path unless the file is signed [D same page], which breaks between the build folder and Program Files.
- Menu: `SetForegroundWindow(hwnd)`, `TrackPopupMenuEx(TPM_RIGHTBUTTON | TPM_RETURNCMD)`, then `PostMessageW(hwnd, WM_NULL)`.
- Tooltip: "MacButWindows: on" / "MacButWindows: off". Menu: On/Off (check), Use F1, F2, etc. as standard function keys (check), Settings..., Quit.
- Icons: on = solid command glyph, off = outline with a slash (shape must differ, not only colour). Light and dark versions chosen by `SystemUsesLightTheme`. At 125 % the small icon is 20 px; ship 16, 20, 24, 32, 40, 48, 64 and 256 px. Load with `LoadIconWithScaleDown` and `GetSystemMetricsForDpi(SM_CXSMICON)`.
- Windows 11 hides new tray icons in the overflow. Microsoft offers no supported programming interface for other icons' placement [D https://devblogs.microsoft.com/oldnewthing/20250929-00/?p=111637], and I found no documented way for an app to promote its own. The user must drag it onto the taskbar once, otherwise the "one click" switch takes two clicks. Say so in the first-run page.

---

## 8. Config, state, logs

**File:** `%APPDATA%\MacButWindows\config.toml` (folder from `SHGetKnownFolderPath` with the shell token). TOML because a person can read and fix it; `toml` 1.2.3 and serde are current and MIT/Apache.

```toml
schema = 1
[keyboard]
top_row = "media"                 # or "function"
[features]
text_navigation = true
option_characters = true
explorer_finder_keys = true
quick_look = true
screenshots = true
[hotkeys]
toggle = "ctrl+option+cmd+esc"
[shortcuts]                       # only differences from the built-in table
"cmd+q" = "app.quit"
```

- **Treat the file as untrusted input to an elevated process.** Size limit 256 KB, unknown keys kept but ignored, values checked against closed enums. Shortcuts map to action names, never to programs, paths or text to type. Otherwise any program could write "type this into the admin console" and gain rights.
- TOML error messages quote the offending line. Log only line, column and key.
- **Single writer = engine.** UI sends `SetConfig`; engine validates, applies, saves, broadcasts the new state. The tray's function-key switch uses the same path. No two-writer races.
- **Atomic save** [M]: write `config.toml.tmp` in the same folder, `sync_all`, `std::fs::rename` over the old file. 500 saves against a tight reader loop: 0 torn reads, 0 rename errors, median 1.0 ms, worst 35 to 39 ms. Plain `fs::write` in the same test gave 43 to 50 torn reads. So never save on the hook thread.
- **Live reload** for hand edits: `ReadDirectoryChangesW` on the folder (not the file: rename replaces it), wait 200 ms of silence, compare a hash of the content to skip own writes, parse, keep the old rules if parsing fails and show a warning in settings.
- **Migration:** read into `toml::Table`, run `migrate_1_to_2(&mut table)` and so on in order, then deserialize with `#[serde(default)]`. Keep a copy as `config.toml.v1.bak` first. A file with a newer schema than the app: load what is understood, do not write.
- Damaged file: rename to `config.bad.toml`, use defaults, tell the user.

**Logs:** `%LOCALAPPDATA%\MacButWindows\logs\engine.log`, 1 MB times 3 files, written by the log thread under the shell token. Keep lines in a memory ring until the shell exists.

Never log keys, by construction:
- Key types get a hand-written `Debug` that prints `Vk(..)`; a unit test checks it (done in the prototype [M]).
- The hook thread cannot log. It bumps counters (events, longest callback in µs, timeouts, reinstalls) that the log thread writes once an hour and on error.
- Log: start, stop, version, elevated or not, on/off, config reload result, action errors by action name, Windows error codes. Not: characters, chords pressed, window titles, file names, clipboard.
- Third-party crates: winit has a `trace!` in its keyboard code (`platform_impl/windows/keyboard.rs:171`) [M]. That one does not print the key, but a later version could. Install a logger that accepts only targets starting with `mbw`.

---

## 9. Start at login: Task Scheduler and install

### Why the location matters
A task that runs with highest privileges starts its exe with no prompt. If a normal program can replace that exe (Downloads, the repo's target folder, %LOCALAPPDATA%), it gets administrator rights at the next sign-in. So: **never register the current path. Copy to `C:\Program Files\MacButWindows\` first.** ACL there [M]: Users read and execute only; Administrators and SYSTEM modify. `C:\ProgramData` is not good enough: Users may create folders in it [M].

### Flow
1. User turns on "Start at login" in the unelevated UI. `ShellExecuteExW` verb `runas`, own exe, `--install` (the one UAC prompt). Unsigned, so UAC shows "Unknown publisher".
2. `--install`: check it really is elevated; target from `FOLDERID_ProgramFiles`; if the folder exists, require owner Administrators, SYSTEM or TrustedInstaller and no reparse point; copy its own image to `MacButWindows.exe.new`, flush; ask the running engine to quit through the pipe and wait for the guard; replace the exe (`MoveFileExW` with replace, or rename the old one aside); register the task; Start menu shortcut; then `IRegisteredTask::Run`, so the new instance gets the same token, session and priority as at logon. Do not start it as a child of the installer.
3. If UAC is refused, nothing has changed: put the switch back.
4. Turning it off: the elevated engine can delete the task itself on `DisableStartAtLogin` without a prompt.
5. Update: run the new exe, same `--install`. Uninstall: `--uninstall` deletes task, shortcut and folder (`MoveFileExW` delay-until-reboot for the running file); leave the user's config unless asked.
6. Before install the app still works unelevated; settings shows "Shortcuts do not work in apps that run as administrator until this is on".

### Task definition
XML in `app-proto/task.ps1`. Validated with `TASK_VALIDATE_ONLY` from a normal process, nothing registered; a typo was rejected as expected [M].

| Setting | Default [M] | Use | Why |
|---|---|---|---|
| Priority | 7 | **4** | 7 gives BELOW_NORMAL priority class [D https://learn.microsoft.com/en-us/windows/win32/taskschd/tasksettings-priority]: bad for a keyboard hook |
| ExecutionTimeLimit | PT72H | **PT0S** | otherwise Windows ends the app after 3 days |
| DisallowStartIfOnBatteries / StopIfGoingOnBatteries | true / true | false | |
| MultipleInstances | IgnoreNew | IgnoreNew | |
| LogonType / RunLevel | | InteractiveToken / HighestAvailable | no stored password |
| Trigger | | LogonTrigger with the user's SID, no delay | |
| Command | | literal `C:\Program Files\MacButWindows\MacButWindows.exe`, argument `--task` | no variables, no `$(Arg0)` |
| Security descriptor | | `D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;<user SID>)` (parses [M]) | user may read and run it, not change it |

- Registering with highest run level needs an elevated process [D https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks]. The creator can by default update and delete the task (same page), hence the explicit descriptor.
- With read+execute the UI can start the elevated engine later without UAC. Safe, because command and arguments are fixed and the engine accepts nothing dangerous.
- Implementation: `windows` crate, `ITaskService::Connect`, `ITaskFolder::RegisterTask(path, xml, TASK_CREATE_OR_UPDATE, ...)`. Not `schtasks.exe`. The `planif` crate is from 2023: skip.
- Task's own restart settings are not a watchdog; that is the guard's job.
- Security products may dislike "unsigned + keyboard hook + SendInput + elevated logon task". A plain windows-reactor sample was flagged by Defender in December 2026 (windows-rs issue #5621). If it happens the user decides about an exclusion; the app must never add one.

---

## 10. Build: manifest, icon, version, profile

Built and checked [M]: `winresource` 0.1.34 found the SDK's rc.exe, version fields show in Explorer, PerMonitorV2 and asInvoker are in the file, exe runs with the linker flags.

`app.manifest` (full file in `app-proto/one_exe/app.manifest`): `requestedExecutionLevel level="asInvoker" uiAccess="false"`; `dpiAwareness` PerMonitorV2; `longPathAware`; `activeCodePage` UTF-8; Common Controls 6; supportedOS Windows 10/11 id.
- asInvoker, not requireAdministrator: the same exe is also the unelevated UI, and elevation comes from the task or `runas`.
- `uiAccess="true"` would let an unelevated hook reach admin windows, but needs a trusted signature and is not what the user chose.

```rust
// build.rs
let mut r = winresource::WindowsResource::new();
r.set_icon_with_id("assets/app.ico", "1").set_manifest_file("app.manifest")
 .set("ProductName", "MacButWindows").set("FileDescription", "MacButWindows").set_language(0x0409);
r.compile().unwrap();
println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
println!("cargo::rustc-link-arg-bins=/CETCOMPAT");
```
```toml
# Cargo.toml
[profile.release]
opt-level = "s"        # 8.85 MB against 10.29 MB (the smaller build also has the static CRT), no clear speed loss in noisy runs
lto = "fat"
codegen-units = 1
panic = "abort"
strip = "symbols"
[profile.release.package.mbw-core]
opt-level = 3
```
```toml
# .cargo/config.toml
[target.x86_64-pc-windows-msvc]
rustflags = ["-C", "target-feature=+crt-static"]
```
- Without `crt-static` the exe imports VCRUNTIME140.dll; with it, only Windows DLLs [M]. Fewer things to break.
- Release build with fat LTO takes 1.5 to 2.5 minutes for the Slint exe [M]. Use thin LTO or plain dev builds while working.
- Windows bindings: use `windows-sys` 0.61.2 (hook, SendInput, tray, pipe) and `windows` 0.62.2 (COM: Task Scheduler, UIA). Slint 1.19.1 already pulls exactly these [M], so nothing is compiled twice. 0.101 exists, but adds a second copy.
- `FileDescription` is what Task Manager and UAC show: keep it "MacButWindows".

---

## 11. Suggested workspace

```
crates/
  mbw-core      pure: key engine, chord parser, config types + migration, action ids, US option-character table. No Windows crate.
  mbw-win       Windows adapters: hook, SendInput, foreground info, tray, pipe, task, impersonation, spawn_as_desktop_user
  mbw-app       the exe: main.rs role switch, guard, engine wiring, ui/ (Slint)
```
`main.rs` must decide the role before touching Slint or COM. `mbw-core` with `#![forbid(unsafe_code)]`.

---

## 12. Testing

### Level 0: pure engine (runs everywhere, milliseconds)
`Engine::event(&mut self, Key, Ctx, &mut Out) -> Verdict`. Time, foreground app ("terminal", "explorer") and layout come in through `Ctx`. Output is a fixed array of key events plus an optional action. See `app-proto-core/core_engine/src/lib.rs`.

- Table tests in a small language: `"cmd+ c+ c- cmd-"` expects `"ctrl+ C+ ctrl- C-"`; in a terminal `"ctrl+ ins+ ctrl- ins-"`; `"cmd+ cmd-"` expects nothing.
- A fake OS records every event that reached Windows and what is still down.
- Property test (proptest, 4000 cases, 0.08 s): random presses, releases, repeats, app changes and on/off switches; then release all physical keys; **nothing may be left down in the fake OS.**

It found two real bugs in my sketch [M]:
1. Hold Q, then press Command: the auto-repeat of Q was taken as a new cmd+Q, and Q's key-up was swallowed, leaving Q stuck. Rule: **a key that went down as a plain key stays a plain key until its key-up.**
2. Switching off and on while a key was held forgot that Windows already owned it, with the same result. Rule: **keep tracking held keys while off, and never clear that record on a toggle.** (With a full unhook when off, tracking is not possible: on switch-on, seed the held set from `GetAsyncKeyState`.)

More properties to add: Windows never sees a lone Win tap; no Alt tap that would open a menu; output length is bounded; a physically held Ctrl or Shift is down again after an injected combination (my sketch does NOT handle this yet); every engine down has exactly one up.

### Level 1: adapter without a hook
The hook procedure takes a `&KBDLLHOOKSTRUCT`; call it directly with made-up structs and a `Sink` trait that records instead of calling SendInput. Covers scan codes, extended flags, injected flag, own `dwExtraInfo` tag.

### Level 2: other parts
- Config: parse, migrate, damaged and newer files, fuzz the parser. Atomic save test exists (`ipc` prototype).
- Crash drill: keep the `crash` prototype as an ignored integration test (`cargo test -- --ignored`).
- Task XML: `TASK_VALIDATE_ONLY` test, registers nothing.
- UI: `i-slint-backend-testing` runs without a window and finds elements by accessible label [D https://docs.rs/i-slint-backend-testing]. It is a preliminary API: pin the exact version.

### Level 3: real injection
Never on this PC while someone works. The hook covers all threads of its desktop [D SetWindowsHookExW page], and injected input goes to the desktop that currently has input [B], so a second desktop does not isolate a test. Options: Windows Sandbox or a VM (a Windows feature the user would have to turn on), or a CI runner [B]. Guard the test binary with `MBW_E2E=1` and refuse if `GetLastInputInfo` shows input in the last 60 s.

### Level 4: checklist with the user
See the end.

---

## 13. Pitfalls

1. Default task priority 7 and the 72 h limit would make the hook slow and end the app after three days.
2. An elevated engine starts elevated children. One careless `Command::new("explorer.exe")` runs as administrator.
3. Message-only windows miss TaskbarCreated; elevated windows need the message filter.
4. `abort()` and fail-fast skip panic hook and exception filter.
5. TOML error text quotes the file, and dependencies may log input at trace level: allow only our own log targets.
6. `FILE_GENERIC_WRITE` on a pipe includes the right to create server instances.
7. ProgramData lets users create folders: someone can create our folder before us.
8. A modal tray menu blocks its thread: heartbeat and hook must be on another one.
9. Slint and egui do not fall back to Segoe UI Symbol for ⌃⌥.
10. First run of each new build is seconds slow. Do not let the guard mistake that for a hang: start the heartbeat check only after the first beat.
11. Foreground: a window opened by a background process may only flash in the taskbar. The engine must call `AllowSetForegroundWindow(child_pid)` right after starting the UI [B: enough after a tray click or hotkey; test live].
12. Two Windows settings are called "theme": apps (`AppsUseLightTheme`, settings window) and system (`SystemUsesLightTheme`, tray icon).

## 14. Needs the user present

- Real UAC flow, Program Files copy, task registration, sign out and in; elevated engine starts an unelevated UI; pipe between them.
- Tray: click, menu, Explorer restart (this closes Explorer windows, ask first), icon dragged out of the overflow.
- Toggle hotkey in both states, also while an administrator window is in front.
- Kill the engine while Command and Shift are held, check nothing sticks.
- Lock and unlock, sleep and wake, UAC prompt while keys are held.
- Defender's reaction to the installed exe.
- Look and feel of the settings window; screen reader pass with Narrator.

## 15. Open choices for the architect

- Off after sign-in: always on (suggested) or remembered.
- Quick Look: Slint/WIC for images and text only, or WebView2 for PDF and media (about 70 MB while open, 0.4 s).
- Keep `quick-look` warm as a hidden unelevated process if 0.1 s feels slow (about 5 MB).
