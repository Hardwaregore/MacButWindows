# Key engine research: WH_KEYBOARD_LL + SendInput

Date 2026-12-27. PC: Windows 11 26H2, build 26300.10253, edition ProfessionalWorkstation.

**Labels.** Every claim carries one:
- **[M]** measured on this PC, read-only.
- **[D]** documented by the vendor, or read in the product's own source code (URL given).
- **[R]** reported by a third party (issue, PR, forum). Not checked here.
- **[B]** believed. Needs a test.
- **[P]** design proposal by me. Not run live.

No hook was installed, nothing was injected, no registry value was changed. So nothing about live hook behaviour is measured on this PC. Section 10 is the live test list.

---

## 0. Answers first

1. **Yes, Win+L still locks when a hook swallows Win.** Microsoft says it cannot be remapped, and every project that tried agrees. A swallowed Win, a remapped Win and an injected Win-up all fail to stop it.
2. **It also affects what we inject.** AutoHotkey's source says an "L" keystroke, *physical or artificial*, locks the PC while Win is physically held. So Cmd+L -> injected Ctrl+L would lock too, not only the raw key.
3. **Only one workaround fits this product:** the per-user policy value `DisableLockWorkstation=1`. It needs an elevated process here [M]. While it is 1, *all* locking is off, including Start > Lock and `LockWorkStation()`.
4. **Proposal: arm that value only while Command is physically held** (plus a short linger), in a volatile registry key. Everything else that locks the PC then keeps working. Needs one live test; the fallback is to hold it while the engine is on.
5. **ctrl+cmd+Q** clears the value, then calls `LockWorkStation()`.
6. **Terminals:** Cmd+C -> **Ctrl+Insert**, Cmd+V -> **Shift+Insert**. This works in Windows Terminal, conhost, mintty and xterm.js. Never send Ctrl+C: with no selection it interrupts the running program.
7. **Rust trap:** `winit` (so egui/eframe, iced, and `tao`/Tauri) registers raw keyboard input by default. While a window of *that same process* has focus, Windows does not call that process's own LL keyboard hook. Turn it off or put the settings UI in another process.
8. **My fuzz test found a stuck-Win bug** in the obvious design. Fix in section 3.3.

---

## 1. Win+L

### 1.1 Evidence

| Claim | Label | Source |
|---|---|---|
| Win+L and Ctrl+Alt+Del "cannot be remapped as they are reserved by the Windows OS" | D | https://learn.microsoft.com/en-us/windows/powertoys/keyboard-manager |
| PowerToys maintainer: they are unaffected "because they can't be overridden by low level hooks". Reporter had remapped Win to Alt; physical Win+L still locked | R | https://github.com/microsoft/PowerToys/issues/4243 |
| PowerToys has no plan to change this (closed as by design) | R | https://github.com/microsoft/PowerToys/issues/34250 |
| kanata (same technique as ours): Win+L "cannot be intercepted before running their default action" on Windows 11 LLHOOK | D | https://github.com/jtroo/kanata/blob/main/docs/platform-known-issues.adoc |
| AutoHotkey: an "L" keystroke (physical or artificial) locks whenever a Win key is physically down; artificially releasing Win is not enough | D (source comment) | https://github.com/AutoHotkey/AutoHotkey/blob/v2.0/source/keyboard_mouse.cpp (~line 245) |
| Same file: `{Text}` mode (KEYEVENTF_UNICODE) does not trigger it | D (source comment) | same |
| AutoHotkey hook.cpp: treats the lock as firing only when *no other* modifier than Win is down | D (source comment) | https://github.com/AutoHotkey/AutoHotkey/blob/v2.0/source/hook.cpp (~line 1900) |
| The hook *does see* Win+L; returning nonzero just does not stop the lock | R | https://github.com/dante-sparras/winshell/pull/1091 |
| `winlogon.exe` contains the string `DisableLockWorkstation`; `user32.dll` and every `win32k*.sys` in System32 do not | M | byte scan of System32 .exe/.dll/.sys |

The last row suggests that winlogon enforces the policy, for both the key and the API [B].

**Conflict in the sources.** AutoHotkey's hook.cpp says Win+L can be simulated. A Chromium review says it "only works when issued from a physical keyboard" (https://codereview.chromium.org/1930473003). Do not rely on injecting Win+L to lock.

### 1.2 Workarounds compared

| Option | Stops Win+L? | Side effects | Toggle | If we crash | Verdict |
|---|---|---|---|---|---|
| **A. Policy value** `HKCU\Software\Microsoft\Windows\CurrentVersion\Policies\System\DisableLockWorkstation`=1 (DWORD) | Yes [R, several] | See 1.3 | Live, "takes effect immediately" [R] https://learn.microsoft.com/en-us/answers/questions/1306201/ | Value stays set until removed. Solved in 1.4 | **Use** |
| **B. Scancode Map** (HKLM), Win -> an unused key such as F20 | Should: the system never sees a Win key [B] | All users, all keyboards, sign-in screen too. **No Win key at all when the app is off, crashed or not started.** Off mode would have to inject Win | **Reboot needed on and off** [D] | Command stays dead until the map is removed and the PC rebooted | Reject. It breaks the one-click off switch |
| **C. Filter driver** (Interception or our own) | Reported as the fix by kanata's maintainer [R] | Driver install and signing. kanata lists Interception input dying after enough sleep/replug cycles [D, same doc] | Reboot to install [B] | Driver-dependent | Reject |
| **D. Keyboard Filter** (Windows feature) | Has a Win+L rule | Blocks keys, does not remap | Reboot to enable | n/a | **Not available:** only Enterprise/Education/IoT [D] https://learn.microsoft.com/en-us/windows/configuration/keyboard-filter/ . This PC is Pro for Workstations [M] |
| **E. `NoWinKeys` policy** | **No.** It excludes Win+L and Win+U [D] https://www.autohotkey.com/docs/v2/misc/Override.htm | - | - | - | Useless here |
| **F. Swallow, remap to Ctrl, or inject Win-up** | **No** (1.1) | - | - | - | Useless here |
| **G. RegisterHotKey(MOD_WIN,'L')** | No: already owned by the system [B] | - | - | - | Useless here |

Scancode Map facts: https://learn.microsoft.com/en-us/previous-versions/windows/hardware/hid/keyboard-and-mouse-class-drivers . If B is ever wanted, do not map to F13-F19; this keyboard has those keys.

### 1.3 Exact side effects of option A while the value is 1

| What | Effect | Label |
|---|---|---|
| Win+L | does nothing | R, several |
| Start menu > Lock, and Lock on the Ctrl+Alt+Del screen | removed | R; the policy text covers Ctrl+Alt+Del [D] https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-admx-ctrlaltdel |
| `LockWorkStation()` / `rundll32 user32.dll,LockWorkStation` | does not lock. The API may still return success; it only reports that the request started [D] | R + D https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-lockworkstation |
| Lock after sleep / hibernate | **one source says these stop locking too** | R https://mkoerner.de/disable-windows-lock-shortcut/ |
| Secure screen saver, Dynamic Lock | unknown; no source found | - |

Files in System32 that contain the value name [M]: winlogon, wininit, Taskbar, shutdownux, powercpl, SettingsHandlers_User, RDXTaskFactory, Windows.Internal.Shell.Broker, Windows.Internal.Management.SecureAssessment.

This PC [M]: S3 sleep and hibernate available, no Modern Standby. Sleep on AC is set to never; the display turns off after 15 min. No secure screen saver configured, Dynamic Lock not configured. The "require sign-in on wake" value was not returned by powercfg, so it is unknown. The exposed case here is mainly a manual sleep.

**Permission [M]:** on this PC the user has only ReadKey on `HKCU\...\CurrentVersion\Policies`; Administrators and SYSTEM have full control. **So a non-elevated engine cannot free Cmd+L.** Without the "start as administrator" task, Cmd+L locks the PC. The settings page must say so.

### 1.4 Proposed design: the lock gate [P]

Win+L needs Win held, so the value only has to be 1 during that time.

- **Command down** (engine on): set the value to 1.
- **Command up:** start a 2 s timer, then delete the value. A new Command-down cancels the timer. The linger covers a slow winlogon read.
- Start > Lock, sleep, hibernate, idle lock and Dynamic Lock then behave normally whenever Command is not held.

**Where to write.** The hook must finish before the next key is processed, so a write *inside* the Command-down callback is ordered before any L. A worker thread is not. Use one `RegSetValueExW` on an already open handle, and only when the gate is not already set. This is the single exception to "no registry work on the hook thread". Its latency is **not measured** (I could not write to the registry). Measure it; if the worst case exceeds about 5 ms, use the fallback mode.

**Fallback mode**, if the live test shows winlogon caches the value or the race is lost: value = 1 for as long as the engine is on, and:
- delete it on `PBT_APMSUSPEND`; set it again after `WTS_SESSION_UNLOCK`;
- delete it before our own lock, on engine off, exit, `WM_ENDSESSION` and panic.

**Crash recovery, in both modes:**
1. Create the `System` subkey with `REG_OPTION_VOLATILE`. A volatile key is kept in memory and lost when the hive unloads [D] https://learn.microsoft.com/en-us/windows/win32/api/winreg/nf-winreg-regcreatekeyexw . **That subkey does not exist here today [M]**, so we would create it. Worst case after a crash: sign out or reboot fixes it [B: the user hive unloads at sign-out].
   The flag is ignored if the key already exists, so check `lpdwDisposition`.
2. On every start, delete a leftover value if our own state file says we set it.
3. If the value was already 1 before we ever set it, someone else owns it. Leave it alone, and tell the user locking is off by policy.
4. Uninstall deletes it.

**Hive trap: Administrator protection.** When this Windows feature is on, elevated processes run as a hidden, separate-profile account [D] https://learn.microsoft.com/en-us/windows/security/application-security/application-control/administrator-protection/ . `HKEY_CURRENT_USER` in our elevated engine is then the *wrong* hive. It is off here: `TypeOfAdminApprovalMode`=1 [M], 1 = legacy mode [D] https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-localpoliciessecurityoptions . But it is now available and can be switched on in Windows Security.
**Write to `HKEY_USERS\<SID>` instead.** Get the SID from the token of the shell process (`GetShellWindow` -> pid -> `OpenProcessToken` -> `TokenUser`). The same applies to our own settings file: do not derive its path from the elevated profile.

### 1.5 ctrl+cmd+Q

On the worker thread, not in the callback:
1. Cancel the gate timer and delete the value.
2. `LockWorkStation()`. It must be called from the interactive desktop [D]; a scheduled task running "only when user is logged on" is there [B].
3. Wait up to 2 s for `WTS_SESSION_LOCK`. If it does not come, show an error.
4. The gate re-arms by itself at the next Command-down.

The order "set 0, lock, set 1" is what AutoHotkey users report working [R]. Another tool, SoftLock, also clears the value before `LockWorkStation()` [R] https://github.com/whyarealltheuserstaken/softlock/releases/tag/v0.1.10 .

Do **not** use `WTSDisconnectSession`/`tsdiscon` as the normal path. SoftLock dropped it because of a black flash and a vanishing cursor on Windows 11 [R, same link].

Windows' own Win+Ctrl+Q opens Quick Assist [D] https://support.microsoft.com/en-us/windows/keyboard-shortcuts-in-windows-dcc61a57-8ff0-cffe-9796-cb9706c75eec . We swallow Win and Q, so it should not appear [B].

---

## 2. What else a hook cannot intercept

| Combination | Can we block/remap it? | Label |
|---|---|---|
| Ctrl+Alt+Del (here: control+option+forward-delete) | Never. AutoHotkey also could not fake it | D |
| Win+L | Only with the policy (section 1) | D/R |
| Win+G (Game Bar) | "Often opens the Xbox Game Bar, even when reassigned" | D (PowerToys page). Game Bar 7.326 is installed here [M]. Affects **Cmd+G** (find next). Fix: the user turns off the Game Bar shortcut in Settings. Test first |
| Win+Alt+R and other Game Bar keys | Reported like Win+G | R https://learn.microsoft.com/en-us/answers/questions/1286619/ |
| Anything on the UAC prompt, lock screen or sign-in screen | Never. Hook is not called there | D (PowerToys FAQ) |
| Keys while an elevated window has focus, if we are not elevated | No | D https://learn.microsoft.com/en-us/windows/powertoys/administrator |
| fn | "Cannot be remapped (in most cases)"; it is not a keyboard event | D. Matches the HID probe |
| Win+Ctrl+Shift+B (graphics reset) | Unknown. Test before giving cmd+ctrl+shift+B a meaning | B |
| Sleep/Power keys | May bypass the hook | B |

**Interceptable, but arrive as chords:**
- Copilot key = LeftShift + LWin + F23; Office key = Win+Ctrl+Alt+Shift [D, PowerToys page]. The second is the same as holding cmd+ctrl+option+shift.
- Pause sends only a key-down [D]. Do not wait for its release.
- Num Lock toggles *before* the hook runs. PowerToys has code to flip it back [D, source]. **Never swallow Num Lock (Clear on the A1843) without that.**

Win+U is excluded from `NoWinKeys`, but neither PowerToys nor kanata lists it as unblockable. Test Cmd+U (underline).

---

## 3. Engine design

### 3.1 Shape [P]

```
hook thread (TIME_CRITICAL)            worker thread(s)                    main thread
 WH_KEYBOARD_LL + message loop          window actions, COM/UIA,            hidden window: WTS, power, WM_HOTKEY,
 pure state machine                     screenshots, LockWorkStation,       tray, WinEvent hooks
 SendInput for key->key mappings        gate timer                          posts RESET / REHOOK to hook thread
        |-- lock-free queue of actions -->|
        |<-- atomic snapshot of context (foreground kind, terminal?, explorer?, text focus?)
```

- The callback never does: COM, UIA, `SendMessage`, file work, logging, allocation, blocking locks.
- Context (which app, is it a terminal) is **precomputed** on `EVENT_SYSTEM_FOREGROUND` / `EVENT_OBJECT_FOCUS` and read as an atomic.
- Key-to-key mappings call `SendInput` *inside* the callback, before returning 1. PowerToys does the same [D] https://github.com/microsoft/PowerToys/tree/main/src/modules/keyboardmanager/KeyboardManagerEngineLibrary . The next physical key waits until we return, so order is kept. Posting the injection to another thread lets a fast typist's next key overtake it [B].
- `SendInput` in the callback re-enters the callback with our own events. AutoHotkey documents this recursion in hook.cpp. So: **check the tag first**, and drop any `RefCell`/lock borrow before injecting.

### 3.2 Documented facts to respect

| Fact | Source |
|---|---|
| The installing thread needs a message loop; use a dedicated thread that returns immediately | https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc |
| `LowLevelHooksTimeout` (HKCU\Control Panel\Desktop) caps callback time; max 1000 ms since Windows 10 1709. **Not set here [M]** | same |
| Default was 300 ms on Windows 7. Ten timeouts were tolerated, the 11th removed the hook | https://learn.microsoft.com/en-us/archive/blogs/alejacma/global-hooks-getting-lost-on-windows-7 (old; current numbers unknown) |
| On timeout the key goes through unprocessed, and the hook can be removed silently | first link |
| Inside the callback `GetAsyncKeyState` does not include the current event | first link |
| One `SendInput` call is never interleaved with other input | https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput |
| `SendInput` is blocked towards higher-integrity windows, and **no error tells you so** | same |
| `LLKHF_INJECTED` 0x10, `LLKHF_LOWER_IL_INJECTED` 0x02 | https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-kbdllhookstruct |

AutoHotkey runs its hook thread at `THREAD_PRIORITY_TIME_CRITICAL` and notes it avoids lag under load [D, hook.cpp ~3830]. Do the same. Do not use a REALTIME process class.

### 3.3 Never leave a key stuck

Rules, implemented and tested in the prototype:

1. **Remember per physical key what we did with its Down** (passed or swallowed), and treat its Up the same way.
2. **An Up we never saw the Down for always passes.** kanata has the same rule and says why: consuming it leaves Windows with a stuck press [D, kanata `llhook.rs`].
3. **Every injected batch is balanced.** Mappings are complete taps in one `SendInput`. Nothing stays held.
4. **One exception:** Cmd+Tab holds a virtual Alt until Command goes up. `reset()` must release it.
5. **When starting to swallow a key, ask Windows if it already thinks the key is down.** If yes, inject its Up (preceded by a mask key for Win/Alt).
6. `reset()` after every period in which we were blind.

**Rule 5 came from the fuzz test, not from the literature.** Failure without it:
> Win pressed on the lock or UAC screen (Windows records it) -> desktop returns, Win still held -> auto-repeat Down reaches us and is swallowed -> Up swallowed -> **Windows believes Win is held until Win is pressed again outside the hook.** Every letter typed becomes a Win shortcut.

**Blind periods and their signal:**

| Event | Signal | Action |
|---|---|---|
| Lock / unlock | `WM_WTSSESSION_CHANGE` 0x7 / 0x8 (needs `WTSRegisterSessionNotification`) https://learn.microsoft.com/en-us/windows/win32/termserv/wm-wtssession-change | reset; on unlock also reinstall |
| UAC secure desktop, Ctrl+Alt+Del screen | `EVENT_SYSTEM_DESKTOPSWITCH` 0x20 via `SetWinEventHook` https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants . UAC uses the secure desktop here [M: PromptOnSecureDesktop=1] | reset |
| Sleep / resume | `WM_POWERBROADCAST` | reset + reinstall on resume |
| RDP / fast user switching | WTS 0x1-0x4 | reset + reinstall |
| Elevated window focused while we are not elevated | foreground change + token check | reset |
| Keyboard unplugged or Bluetooth drop | `WM_DEVICECHANGE` | reset [B: a key held at that moment may stick] |
| Engine off, exit, panic | ourselves | reset, delete gate value, then unhook |

In `reset()`: assume Command/Option are up. Re-read Ctrl/Shift with `GetAsyncKeyState` (they were passed through, so Windows' view is right). If Windows says Win is down after unlock, release it with a mask key.

### 3.4 Which modifiers to hide

| Key | Treatment | Why |
|---|---|---|
| Command (LWin/RWin) | Always swallowed while on | Start never sees it, so no "mask key" trick is needed |
| Option (Alt) | Swallowed; inject a real Alt only for unmapped chords | A lone Alt focuses menu bars; needed for option characters |
| Control, Shift | Passed through | Native Ctrl+C, shift-selection, shift-click keep working |

When a mapping must not contain a held Ctrl/Shift (ctrl+A -> Home), put release, tap, re-press in **one** batch: `Ctrl up, Home down, Home up, Ctrl down`.

Notes:
- **Mask key.** Needed only where Win or Alt was visible to Windows (engine off, blind periods, rule 5). Use 0xE8. AutoHotkey warns that 0x07 now opens Game Bar [D] https://www.autohotkey.com/docs/v2/lib/A_MenuMaskKey.htm . PowerToys uses 0xFF [D].
- **Sticky Keys** shortcut is armed here (flags 510 [M]). Redo as Ctrl+Y lifts and re-presses Shift; whether injected Shift taps count towards the five presses is untested.
- **cmd+click / cmd+scroll** (open in new tab, zoom) need Ctrl held during a *mouse* event, which this design does not do. Options: a small `WH_MOUSE_LL` installed only while Command is down, which injects Ctrl before the click passes; or leave it out. The user did not list it. Ask.

### 3.5 Tagging

- Set `dwExtraInfo` to one distinctive constant on everything we inject; compare the full value. AutoHotkey uses 0xFFC3D44F and neighbours, PowerToys 0x11/0x101/0x111 [D]. Avoid those.
- Our tag: always `CallNextHookEx`, never process.
- Injected by others (`LLKHF_INJECTED`): pass untouched. This covers on-screen keyboard, remote tools, text expanders and Logitech G HUB macros (`lghub` is running here [M]).
- Trade-off: a remote-control tool that injects keys gets plain Windows shortcuts.

### 3.6 Auto-repeat

- Repeats arrive as more Downs with no Up. Same disposition as the first Down; repeat the tap for repeatable actions (arrows, delete, undo).
- One-shot actions (quit, close, lock, screenshot, new tab, switcher toggle) must ignore repeats. **Holding cmd+Q must not quit several apps.**
- `KBDLLHOOKSTRUCT` has no repeat flag; use our own state.

### 3.7 Hook removal: detection and repair

- `UnhookWindowsHookEx` failing with `ERROR_INVALID_HOOK_HANDLE` on our own handle shows Windows removed it (AutoHotkey checks exactly this [D]). So a reinstall also tells us whether the hook had died. Log it.
- Reinstall on every signal in 3.3, plus about once a minute when no key is down [P]. Install and remove on the hook thread.
- **Second line of defence [P]:** also `RegisterHotKey` for ctrl+option+cmd+Esc. While the hook works, Win is swallowed and this never fires. If `WM_HOTKEY` arrives while the engine is on, the hook is dead: reinstall. In off mode it is the toggle. Microsoft reserves Win hotkeys for the system, so registration can fail; handle that.
- **Do not** use a raw keyboard input watchdog in this process (3.8). **Do not** send heartbeat keystrokes: they reset the idle timer and keep the display on [B].

### 3.8 Raw input kills our own hook when our own window has focus

**While a window of a process registered for raw *keyboard* input is in front, Windows does not call that process's own `WH_KEYBOARD_LL` hook.**

| Evidence | Source |
|---|---|
| Automated test, x64 Windows: 0 of 6 keys before removing the registration, 6 of 6 after, with a real winit window | R https://github.com/tvolk131/legato/pull/23 |
| Same symptom in Tauri; fixed with `device_event_filter(DeviceEventFilter::Always)`. Reinstalling the hook every 30 s did not help | R https://github.com/tauri-apps/wry/issues/1761 |
| Same symptom in another Rust shell. It claims *all* hooks in the session are affected, which the others do not support | R https://github.com/renzyxreal/WacOS/pull/102 |
| winit calls `register_all_mice_and_keyboards_for_raw_input` in its event loop constructor, on master and 0.30 | D https://github.com/rust-windowing/winit |

Consequences:
- **Best: engine + tray in one process without winit; settings, Quick Look and Force Quit in a second process** (same exe, other argument). A UI crash or stall then cannot hurt the keyboard either.
- If one process: `event_loop.listen_device_events(DeviceEvents::Never)` right after creating the loop (maps to `RIDEV_REMOVE`), and assert at start with `GetRegisteredRawInputDevices` that usage 1/6 is absent. Registrations are per process and the last one wins.
- **For the fn/HID work:** do not register raw input for usage page 1 / usage 6 in the engine process. Consumer and vendor collections are probably fine [B].

### 3.9 Games and raw input

- Three old reports say a key swallowed by an LL hook also produces no `WM_INPUT` [R] (gamedev.net 550264, autohotkey.com t=6073, bytes.com 469781). One recent project lists it as unmeasured. Untested here.
- Passed keys reach games unchanged. PowerToys warns that key interception can cost FPS [D].
- **Real conflict: ctrl+A/E/K and Option characters.** Ctrl (crouch) + A (strafe) would become Home. Blender is open on this PC right now [M]; it uses Ctrl+A, Ctrl+E and Alt+letter commands [B].
  The user ruled out per-app exclusions and auto-off in games, so gate these two features on **text focus**, not on app names [P]: apply them only when the focused element takes text (system caret from `GetGUIThreadInfo`, or UIA Edit/Document from the worker), otherwise pass Ctrl through and inject real Alt. Needs an architect decision.

### 3.10 Off mode

- Keep the hook installed; pass everything except the toggle chord.
- In off mode Ctrl, Alt and Win are visible to Windows. When the chord fires, swallow Esc and inject the mask key, or Start opens when Win is released.
- Switching while Command is held is handled by rule 1 (tested both ways).
- On switching off: `reset()`, delete the gate value. Real Win+L then locks as usual.

### 3.11 Elevated and non-elevated

| | Task on (elevated) | Task off |
|---|---|---|
| Works in normal windows | yes | yes |
| Works in elevated windows (Task Manager, admin terminal) | yes | **no**: keys act as plain Windows, Start opens |
| Cmd+L reaches the browser | yes (gate) | **no, it locks the PC** |
| UAC prompt, lock screen | no | no |

The elevated engine must not start user apps directly, or they inherit admin rights. Launch through the shell (`explorer.exe`) instead.

---

## 4. Prototype (scratchpad, not in the repo)

`<scratchpad>/hook-proto`

| File | Content | State |
|---|---|---|
| `src/core.rs` | Pure state machine: dispositions, chord table, batches, reset | 12 tests pass [M] |
| `src/win.rs` | Hook proc, SendInput, reinstall, hook thread, lock gate | **Compiles only. Never run** |
| `src/bench.rs` | Times the decision function | avg 3 ns, worst 7.3 us [M]. Excludes SendInput and hook dispatch |

The fuzz test runs 200,000 random sequences of 40 steps with key presses, repeats, engine toggles and blind periods, against a **simulated** Windows key state. It asserts nothing is held at the end. It proves the logic, not Windows' behaviour.

Build facts [M]: `windows` 0.101.0 is in the local cargo cache, edition 2024 works. `RegCreateKeyExW` needs the extra feature `Win32_Security`.

Hook callback skeleton (full version in `win.rs`):

```rust
unsafe extern "system" fn hook_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe {
    if code != HC_ACTION as i32 { return CallNextHookEx(None, code, wp, lp); }
    let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    if k.dwExtraInfo == TAG { return CallNextHookEx(None, code, wp, lp); }              // ours, re-entrant
    if k.flags.0 & LLKHF_INJECTED.0 != 0 { return CallNextHookEx(None, code, wp, lp); } // other tools
    let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let mut out = Batch::new();                                   // fixed array, no allocation
    let v = ENGINE.with(|e| match e.try_borrow_mut() {            // borrow ends before inject()
        Ok(mut e) => e.on_key(Ev { vk: k.vkCode as u8, down }, |v| GetAsyncKeyState(v as i32) < 0, &mut out),
        Err(_) => Verdict::Pass,
    });
    if !out.as_slice().is_empty() { inject(out.as_slice()); }     // one SendInput call
    if v == Verdict::Swallow { return LRESULT(1); }
    CallNextHookEx(None, code, wp, lp)
}}
```

Rules for the real one: no panic may cross the FFI boundary; build with a panic hook that unhooks and deletes the gate value.

**Injection details**
- Navigation keys (Home, End, arrows, Insert, Delete, PgUp, PgDn) are extended keys [D] https://learn.microsoft.com/en-us/windows/win32/inputdev/about-keyboard-input . **Set `KEYEVENTF_EXTENDEDKEY`.** Without it they are numpad keys, and Shift+Home with Num Lock on stops selecting [B]. kanata documents Num Lock and shift-arrow trouble of this kind.
- Fill `wScan` too; some apps read scan codes. Precompute the table at start.
- Injected typed text: `KEYEVENTF_UNICODE`, sent as its own batch.

---

## 5. Terminals

### 5.1 Copy and paste chords

| Terminal | Ctrl+Insert / Shift+Insert | Ctrl+Shift+C / V | Ctrl+C / Ctrl+V | Source |
|---|---|---|---|---|
| **Windows Terminal** 1.25 | **copy / paste** | copy / paste | Bound to copy/paste in this user's settings.json [M]. With no selection the chord goes to the shell [D], so **Ctrl+C interrupts** | defaults.json of the installed version [M]; https://learn.microsoft.com/en-us/windows/terminal/customize-settings/actions |
| **conhost** | **copy (with selection) / paste** | V pastes only if an option is on; **not set here [M]** | Ctrl+C copies only with a selection, else interrupts | D microsoft/terminal `windowio.cpp`, `selectionInput.cpp` |
| **mintty** (Git Bash 3.8.3 [M]) | **copy / paste** | off by default | interrupts / literal | D https://github.com/mintty/mintty/blob/master/docs/mintty.1 . No user config here [M] |
| **VS Code terminal** | **copy / paste** through the browser's copy event; xterm.js deliberately sends nothing for them | copy (with selection) / paste | Ctrl+C copies with a selection, else interrupts | D `terminal.clipboard.contribution.ts`; xterm.js `Keyboard.ts`, `CoreBrowserTerminal.ts` |

-> **Cmd+C = Ctrl+Insert, Cmd+V = Shift+Insert in all of them.** With no selection it does nothing harmful, like a Mac.

Physical ctrl+C is never touched, so it still interrupts. Physical ctrl+A/E/K must also pass through raw in terminals: readline already gives them the Mac meaning in bash. In PowerShell's default Windows mode ctrl+A selects all and ctrl+E/K are unbound [D] https://learn.microsoft.com/en-us/powershell/module/psreadline/about/about_psreadline_functions .

### 5.2 Other Command chords in terminals

**Never forward Cmd+letter as Ctrl+letter in a terminal.** Ctrl+Z suspends or ends input, Ctrl+S freezes output, Ctrl+D closes the shell. Use an allow-list and drop the rest.

| Mac | Windows Terminal [D/M defaults] | conhost / mintty |
|---|---|---|
| cmd+T / N / W | Ctrl+Shift+T / N / W | T: none. N: mintty Alt+F2. W: close the window |
| cmd+F | Ctrl+Shift+F | mintty Alt+F3 |
| cmd+A | Ctrl+Shift+A | none |
| cmd+K (clear) | Ctrl+Shift+K | none |
| cmd+plus / minus / 0 | Ctrl+plus / minus / 0 | mintty: same [B] |
| cmd+comma | Ctrl+comma | none |
| cmd+Z/X/S/D and others | drop | drop |

### 5.3 Editing a command line: do not reuse the normal mapping

**Ctrl+Home deletes everything left of the cursor** in PowerShell (`BackwardDeleteInput`) and cmd.exe; Ctrl+End deletes to the right [D: PSReadLine page; `readDataCooked.cpp`]. The normal cmd+up -> Ctrl+Home would **erase the typed command**.

| Mac | PowerShell, cmd.exe | bash (mintty, WSL) |
|---|---|---|
| cmd+left / right | Home / End | Home / End |
| option+left / right | Ctrl+Left / Right (not Alt: Windows Terminal uses Alt+arrow to change pane [D]) | Ctrl+Left / Right [B: depends on inputrc] |
| option+backspace | Ctrl+Backspace | Ctrl+W, or Alt+Backspace [B] |
| cmd+backspace | **Ctrl+Home** | **Ctrl+U** |
| cmd+up / down | WT: Ctrl+Shift+Home / End (scrolls) | drop |

The window does not tell us which shell runs inside. Default Windows Terminal and conhost to the first column and mintty to the second. WSL inside Windows Terminal will be wrong for cmd+backspace unless the child process is inspected.

### 5.4 Detecting a terminal

| Terminal | Test on the foreground window | Label |
|---|---|---|
| Windows Terminal | class `CASCADIA_HOSTING_WINDOW_CLASS`, or process `WindowsTerminal.exe` | B |
| conhost | class `ConsoleWindowClass`. **Use the class:** `GetWindowThreadProcessId` reports the client program, not conhost | B |
| mintty | class `mintty` | B |
| VS Code, other Electron apps | class is only `Chrome_WidgetWin_1`; the focused element decides. UIA class name should be `xterm-helper-textarea` | B |
| Alacritty, WezTerm, PuTTY | process name list | B |

I did not open terminals to read their classes. Check in one minute with a class-name dump.

**VS Code (`Code.exe`):** ask UIA on the worker after each focus change. If the answer is unknown, use Ctrl+Insert / Shift+Insert: the VS Code *editor* binds those too [D `clipboard.ts`], and they never interrupt. Cost: copying a file in the VS Code file tree probably needs real Ctrl+C [B].

The Claude desktop app (running here [M]) is Electron with a terminal panel, so it is the same case.

---

## 6. Text navigation outside terminals

| Mac | Inject | Shift version |
|---|---|---|
| cmd+left / right | Home / End | Shift+Home / End |
| cmd+up / down | Ctrl+Home / Ctrl+End | + Shift |
| option+left / right | Ctrl+Left / Right | + Shift |
| option+backspace / option+delete | Ctrl+Backspace / Ctrl+Delete | - |
| cmd+backspace | Shift+Home, then Backspace | - |
| ctrl+A / E | Home / End | + Shift |
| ctrl+K | Shift+End, then Delete | - |

### Where the naive mapping fails

| Where | What goes wrong | Do instead |
|---|---|---|
| **Terminals** | Ctrl+Home/End **delete** text | Section 5.3 |
| **Excel, not editing a cell** | **End switches on "End mode"**; Home goes to column A. Mac Excel's cmd+arrow means "edge of the data region" [D] https://support.microsoft.com/en-us/office/keyboard-shortcuts-in-excel-1798d9d5-842a-42b8-9c99-9b7213f0040f | `EXCEL.EXE`: cmd+arrow -> **Ctrl+arrow** |
| Excel ctrl+A/E/K | Hides Select All, Flash Fill, Insert Link | Text-focus gate (3.9) |
| **Classic edit boxes** (dialogs, rename boxes) | Ctrl+Backspace types a box character (0x7F) unless the box uses `SHAutoComplete` [R; D for the second half] https://devblogs.microsoft.com/oldnewthing/20071011-00/?p=24823 , https://github.com/dotnet/winforms/issues/259 | If the focused class is `Edit`: Ctrl+Shift+Left, then Delete |
| **Browser, focus not in text** | Mac cmd+left/right is Back/Forward; Home/End scroll the page | If UIA says no text focus: Alt+Left / Right |
| Explorer file list | Home/End jump in the list | Explorer rules (Finder mapping), but **not** while renaming or in the address/search box |
| **cmd+backspace at line start** | Shift+Home selects nothing. A following Delete would remove the *next* character | Use **Backspace** as the second key. It then joins the line with the previous one, which is the less surprising result |
| VS Code and similar | Home toggles between first text and column 0 ("smart home") [D] | Accept; Mac VS Code binds cmd+left to the same command [D] |
| option+right | Windows stops at the *start* of the next word [D], Mac at the *end* of the current one | Accept. PowerShell too |
| ctrl+K | Mac keeps the text for ctrl+Y; Delete loses it | Accept (ctrl+Y not requested) |
| Browser ctrl+K / E | Hides "search" shortcuts on physical Ctrl | Intended; cmd+K still sends Ctrl+K |
| Vim-like editors, remote desktops, VMs | Own meaning for Home/End | Accept |

The prototype uses these mappings. Never build cmd+backspace or ctrl+K on Cut: it would overwrite the clipboard.

---

## 7. Cmd+Tab

- First Tab: inject `Alt down, Tab down, Tab up`; later Tabs inject only Tab. Command up: `Alt up`.
- Shift passes through, so cmd+shift+Tab goes backwards.
- Windows' switcher lists windows, not apps. If the user wants true app switching, that is a separate UI.
- `reset()` must release Alt; the fuzz test covers this.

---

## 8. Risks, ranked

1. **Cmd+L locks the PC** when not elevated, or if the gate loses its race. Visible and annoying, not harmful.
2. **Policy value left at 1 after a crash:** the PC cannot be locked. Covered by the volatile key and start-up cleanup.
3. **Stuck Win/Alt/Ctrl.** Covered by 3.3; needs live lock/UAC tests.
4. **Hook silently removed** under heavy load. Covered by 3.7.
5. **Raw input in our own UI process** makes shortcuts die in our own windows (3.8).
6. ctrl+A/E/K and Option characters breaking Blender or games (3.9).

Tell the user in Settings, in plain words, that the Cmd+L option briefly turns off PC locking while Command is held.

---

## 9. Sources that could not be read

autohotkey.com forum threads and elevenforum.com refused automated access (403). Statements from them come from search excerpts only and are labelled R.

---

## 10. Live tests needed (user present, about 10 minutes)

| # | Test | Decides |
|---|---|---|
| 1 | Hook swallows Win, no policy. Press Win+L | Confirms the lock on build 26300 |
| 2 | Value set to 1 (elevated), press Win+L, no sign-out | Policy works live |
| 3 | Gate armed only while Cmd is held; press Cmd+L fast, 20 times, in Firefox | Gate mode or fallback mode |
| 4 | Time of the registry write in the callback, 1000 samples | Same |
| 5 | Value 1: Start > Lock, manual sleep and wake, `LockWorkStation()` | Real side effects |
| 6 | ctrl+cmd+Q: locks, and after unlock nothing is stuck | 1.5 |
| 7 | Hold Win while a UAC prompt opens and closes; same with lock/unlock | Rule 5 |
| 8 | Cmd+G and Cmd+U | Game Bar / Accessibility leaks |
| 9 | Focus our own settings window, press Cmd+C and the toggle chord | 3.8 |
| 10 | Cmd+C/V with and without a selection in Windows Terminal, cmd.exe, Git Bash, VS Code terminal, while `ping -t` runs | Section 5 |
| 11 | cmd+backspace, option+backspace, cmd+arrows in Notepad, Word/Excel, Firefox, Explorer rename | Section 6 |
| 12 | A game or Blender with ctrl+A and Option chords | 3.9 |
