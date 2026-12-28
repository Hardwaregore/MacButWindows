# Top row and fn on the Apple A1843 under Windows 11

Labels: **[M]** measured on this PC on 2026-12-27, **[D]** documented (URL given), **[S]** stated by a third-party project and not checked here, **[B]** believed, not proven.

Tools I built (read-only, no hooks, no injection, no settings changed):
- `<scratchpad>/research/topprobe` with subcommands `keys`, `kparse`, `ddc`, `ddcpar`, `hdr`, `ci`, `apple`, `fnwatch [seconds]`
- `<scratchpad>/research/patterns`: the code patterns below. Compiled, and the brightness arithmetic is unit-tested. The code that injects, draws or sets brightness was **not run**.

## 0. What to decide from this

1. **fn cannot be read from user mode in a way worth shipping.** Ship version 1 without fn. The switch "Use F1, F2, etc. as standard function keys" is the only way to a bare F-key.
2. **Eject is as invisible as fn.** The kernel's own translation table has no entry for it [M]. No version 1 feature may depend on Eject.
3. **The least bad fn route is Apple's own KeyMagic2 driver.** Its INF lists this exact keyboard over USB and Bluetooth [D]. The licence I found limits Apple's Boot Camp software to Apple-branded computers, so the user has to make that choice. The app should detect the driver and cooperate, and must not download, bundle or install it.
4. **F13-F19 arrive as ordinary keys** [M for the translation]. The numeric keypad `=` key arrives as VK_CLEAR and needs a fix in our app.
5. **There are two active monitors, not one** [M]: a DELL P3425WE (3440x1440, HDMI) and an HP 27f 4k (DisplayPort). Both accept DDC/CI brightness reads. This corrects the brief, and affects brightness, the indicator, screenshots and window work.
6. **Never call `GetMonitorCapabilities`.** It took 1.8-2.1 s, and it fails on the HP although brightness works [M].
7. **A physical monitor handle of 0 is valid** [M]. A null check would switch brightness off on both displays.
8. **Smart App Control is in evaluation mode on this PC** (`VerifiedAndReputablePolicyState` = 2) [M; meaning of 2 is B]. If Windows moves it to enforcement, it blocks unsigned programs it does not recognise [D]. That could stop MacButWindows itself, not just a driver.

## 1. Can fn be read from user mode?

### 1.1 What the keyboard sends

Keyboard collection, report id 1, 10 bytes: `[0]=01 [1]=modifiers [2]=reserved [3..8]=six keys [9]=special bits`.

- The descriptor puts Eject (0x0C:0xB8, 1 bit) and then a 7-bit value 0x00FF:0x03 in the last byte [M]. So Eject should be mask 0x01, and fn 0x02 as the lowest bit of that 7-bit field [B for this model].
- MagicFn documents exactly those masks for the USB-C models (05AC:0321/0320): bit 0 Eject, bit 1 fn [S] https://github.com/dalton-baker/MagicFn
- fn does not change the other bytes. The host does all the fn mapping. Linux does it in `hid-apple.c`, where 0x026C uses the table `magic_keyboard_2015_fn_keys`: F1/F2 brightness, F3 scale, F4 dashboard, F7-F9 media, F10-F12 volume, fn+arrows, fn+backspace, fn+return. F5/F6 have no entry, which matches the blank keycaps [D] https://github.com/torvalds/linux/blob/master/drivers/hid/hid-apple.c
- One author reports that the fn field is declared with the logical range 0..0, so Windows drops it as out of range [S] https://github.com/devuterian/MagicKeyRemap

### 1.2 Collections present [M]

| Interface | Collection | Reports | GENERIC_READ | fn? |
|---|---|---|---|---|
| MI_00 col01 | 0xFF00:0x0B | E0 (4 bytes), 9A (1 byte) | yes | none declared |
| MI_00 col02 | 0xFF00:0x14 | 90: battery flags and percent (read `90 03 57`) | yes | no |
| MI_01 col01 | 0x01:0x06 keyboard | 1 | error 5 | **yes** |
| MI_01 col02 | 0x0C:0x01 consumer | 52: play, FF, rewind, next, previous; feature 9 | yes | none declared |
| MI_01 col03 | 0xFF00:0x06 | 3F (64 bytes) | yes | none declared |

Side benefit: byte 2 of report 0x90 is the battery percentage (0x57 = 87) [M for the bytes; S for the meaning: MagicKeyHelper].

`topprobe fnwatch 4` opened the four readable collections and got 0 reports with nobody asked to press anything [M]. That proves the tool runs, **not** that fn is silent there. The user has to press the keys (section 7).

### 1.3 Every user-mode route

| Route | Works for fn? | Reliability | Latency | Security / antivirus | Verdict |
|---|---|---|---|---|---|
| Raw Input, keyboard | No. Registration is per top-level collection, and a keyboard arrives as `RAWKEYBOARD` (make code, flags, VK), not as the HID report | n/a | n/a | normal | Use only to tell keyboards apart |
| Raw Input on usage 0x00FF:0x03 | No. That is a field inside the keyboard collection, not a collection | n/a | n/a | normal | No |
| `ReadFile` on the keyboard collection | No: error 5 [M]. Windows opens keyboards for exclusive use [D] | n/a | n/a | n/a | No. Administrator rights should not help [B, not tested: needs UAC] |
| `HidD_GetInputReport`, access 0 | No: error 1 [M] | n/a | n/a | n/a | No |
| Vendor or consumer collections | Nothing in the descriptors. Live check pending | n/a | n/a | normal | Very unlikely |
| ETW from the USB stack | Possibly, USB only, as administrator. A 2023 paper mentions older work that used the USB2/USB3 providers as a keylogger https://ar5iv.labs.arxiv.org/html/2302.04541 . Not tested here | The same paper dropped the idea over reproduction problems, buffer limits and mixed events | The flush timer minimum is **1 second** [D], useless for a modifier | It records every keystroke, passwords included, by a known keylogger method. High detection risk [B] | **Reject** |
| WinUSB on MI_01 | Yes, but the device stops being a keyboard | Nothing types until our app runs: no sign-in screen, no UAC desktop | low | the app becomes the keyboard driver | **Reject** |
| Disable `kbdhid`, read the collection, re-inject | Unknown | same loss of sign-in and UAC typing | low | same | **Reject** |
| Interception-style filter above `kbdclass` | No, it sits above the point where fn is lost | n/a | n/a | kernel driver | No |

Sources: exclusive access https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/top-level-collections-opened-by-windows-for-system-use and https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/keyboard-and-mouse-hid-client-drivers ; Raw Input https://learn.microsoft.com/en-us/windows/win32/inputdev/about-raw-input ; ETW timer https://learn.microsoft.com/en-us/windows/win32/api/evntrace/ns-evntrace-event_trace_properties

## 2. Drivers that expose fn

### 2.1 Security state of this PC [M]

Secure Boot on. Memory Integrity running, strict mode. Test signing off. Vulnerable driver blocklist on. Smart App Control in evaluation. No filter on the Apple keyboard (`HidUsb` and `kbdhid` only). No WDK (the SDK has no `km` folder).

So every **test-signed** driver is out unless the user turns Secure Boot off and test signing on. Do not suggest that.

Since the April 2026 update, Windows 11 24H2 and later stop trusting old cross-signed kernel drivers. WHCP-signed drivers and an allow list stay trusted. It starts in evaluation and enforces after 250 h of uptime and 3 restarts without a violation [D]:
https://support.microsoft.com/en-US/Windows/Hardware/Drivers/the-windows-driver-policy
https://techcommunity.microsoft.com/blog/windows-itpro-blog/advancing-windows-driver-security-removing-trust-for-the-cross-signed-driver-pro/4504818
I could not read which mode this PC is in: `citool` needs administrator rights.

### 2.2 Apple KeyMagic2 (`AppleKeyboardMagic2`)

I read the INF text only, from two public copies. I did not download the driver.
https://github.com/subdiox/WindowsSupport/blob/master/BootCamp/Drivers/Apple/AppleKeyboardMagic2/Keymagic2.inf (DriverVer 11/11/2019, 6.1.7800.0)

| Question | Answer |
|---|---|
| Is PID 026C listed? | **Yes** [D, in both copies]: `USB\VID_05AC&PID_026C&MI_01` and `BTHENUM\{00001124-...}_VID&0001004c_PID&026C`. The header comment says "Model A1843 and A1644" |
| Where does it sit? | `LowerFilters = KeyMagic2` on the USB or Bluetooth HID device, below HIDClass. KMDF 1.15, demand start |
| Settings | `HKLM\SYSTEM\CurrentControlSet\Services\KeyMagic2`: `OSXFnBehavior` (REG_BINARY, 1 byte, default 01), `enable`, `Keymap`, `KeymapFn`, `KeymapNumlock`, subkey `KeyboardTable` |
| `OSXFnBehavior` | 1 = media first, fn gives F-keys. 0 = F-keys first, fn gives media [S: MagicKeyHelper] |
| `Keymap` (always active) | F14 -> Print Screen, F15 -> Scroll Lock, F16 -> Pause (HID 69->46, 6A->47, 6B->48) [D] |
| `KeymapFn` (fn held) | A numeric pad on the letters: J K L = 1 2 3, U I O = 4 5 6, M = 0 and so on [D for the table; B that it is active on this model] |
| Built in | fn+arrows, fn+backspace, fn+return, fn+Esc; F1/F2 and F7-F12 through an added consumer collection, report 0x53. **F3-F6 are left alone, with or without fn** [S: MagicFn] |
| Eject | Dropped inside the driver [S: MagicKeyHelper] |
| Signature | "Microsoft Windows Hardware Compatibility Publisher", valid [S: MagicKeyHelper, for 6.1.7600.0]. If right, the 2026 driver policy accepts it |
| Memory Integrity | **Not confirmed.** Microsoft requires compatibility of all drivers since Windows 10 1607, and the HLK test for it must pass before Microsoft signs [D] https://learn.microsoft.com/en-us/windows-hardware/test/hlk/testref/driver-compatibility-with-device-guard , so it is likely. I found no report either way |
| Same model tested on Windows 11? | I found no report for the A1843 with this driver. MagicKeyHelper covers the A1644 (PID 0267) on Windows 11 |
| Known crash | It bugchecks when stacked with a UMDF USB driver such as MagicFn's [S]. Never combine them |

**How Apple distributes it.** Only inside the Boot Camp support software: through Boot Camp Assistant on an Intel Mac https://support.apple.com/en-ie/102465 , or as `BootCampESD.pkg` on Apple's update servers, which https://github.com/timsutton/brigadier fetches. One such package still answers on Apple's CDN: HTTP 200, 713,634,112 bytes, headers only [M]. There is no stand-alone download.

**Licence.** The Boot Camp licence I found on Apple's site grants use of one copy "on a single Apple-branded computer at a time". It also forbids redistribution and splitting up the bundle [D] https://www.apple.com/legal/sla/docs/Boot_Camp_Utility.pdf . That text is for the *Boot Camp Utility* and dates from 2009. I did not find the exact licence shipped with the 2019-2022 package. Conclusion for the app: never bundle it, never fetch it, never automate its install. Mention it as something the user may decide on.

### 2.3 Others

| Product | A1843? | Signing | Usable here? |
|---|---|---|---|
| Magic Utilities (commercial, https://magicutilities.net/magic-keyboard/features ) | Lists "Magic Keyboard with Numeric Keypad", USB and Bluetooth | Vendor says signed by Microsoft and fine with Secure Boot | Probably. Search listings of the vendor's shop show about US$20 per device per year and a 28-day trial; the page itself did not render a price for me https://magicutilities.net/buy-now . Memory Integrity not mentioned. Does its own top-row and modifier remapping, so it overlaps with our app. Its page says Eject acts as fn on the numeric model |
| OpenMagic https://github.com/alefbarbeli/OpenMagic | **Yes, tested on 05AC:026C, USB and Bluetooth** | test-signed | No (Secure Boot off) |
| Apple Peripherals for Windows https://github.com/sheehanmunim/apple-peripherals-for-windows | INF lists 026C, turns fn into F23 | README describes a Microsoft-signed build, but the notes of the newest release (v0.3.8) say the keyboard driver is **not bundled** | Not today. The cleanest design if it is ever signed |
| magic-keyboard-driver-windows, MagicKeyRemap, Magic Keyboard Fix, WinAppleKey | Mostly other models | test-signed | No |
| MagicFn https://github.com/dalton-baker/MagicFn | No (0320/0321 only) | **user-mode driver, self-signed**, Secure Boot stays on | Not as is, but it shows a route (2.5) |

Licences: MagicFn is GPL-3.0 and Apple Peripherals GPL-2.0, so copying their code would put our app under the GPL. thinhnh113/magic-keyboard-driver-windows states no licence, so nothing may be copied. OpenMagic, MagicKeyHelper and Magic Keyboard Fix are MIT. `Vicky-China/AppleMagicKeyboard-Windows` has a licence that excludes Anthropic systems: I kept nothing from it, and it should not be opened or used by Claude in this project.

### 2.4 Our own KMDF filter: what signing needs

1. A Windows Hardware Developer Program account, which needs an **EV code-signing certificate** [D] https://learn.microsoft.com/en-us/windows-hardware/drivers/install/kernel-mode-code-signing-policy--windows-vista-and-later- . EV certificates go to organisations, not individuals [S, reseller sites].
2. Either HLK test logs for WHCP, or attestation signing. Microsoft now describes attestation as being for testing scenarios [D] https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation . Whether attestation-signed drivers load under the 2026 policy is an open question in the comments of Microsoft's announcement.
3. Memory Integrity compatibility.

For one user and one keyboard this is not proportionate. **Do not build it.**

### 2.5 Our own user-mode (UMDF 2) driver: possible, not for version 1

MagicFn replaces `hidusb` on MI_01 with `mshidumdf` plus a UMDF 2 DLL, reads the reports itself, and gives Windows a changed descriptor. That model is documented [D] https://learn.microsoft.com/en-us/windows-hardware/drivers/wdf/creating-umdf-hid-minidrivers . A UMDF DLL is not kernel code, so kernel signing and Memory Integrity do not apply to it. The package catalog still needs a signature this PC trusts.

- For: would expose fn **and** Eject, for example as F24 and F23. This keyboard's descriptor accepts key usages up to 0xFF [M]. A bug should crash a host process, not Windows [S].
- Against:
  - USB only. MagicFn does not support Bluetooth, and I know of no UMDF way to do it.
  - A self-signed certificate must go into the machine's trusted roots. Whoever holds its private key can sign things this PC trusts.
  - If Smart App Control starts enforcing, a self-signed DLL would be blocked [B, from D], and the Apple keyboard would then not work over USB at all.
  - Microsoft advises against new HID transport minidrivers [D].
  - Needs the WDK, administrator rights, and a live test with a second keyboard ready.

Treat it as a separate project that only starts if the user asks for fn after seeing the trade-offs.

### 2.6 Detecting a driver and cooperating

Detection needs no administrator rights and works today (`topprobe apple`) [M]:

1. `CM_Get_Device_Interface_ListW(GUID_DEVINTERFACE_HID, PRESENT)`, keep paths with `vid_05ac&pid_026c` (USB) or `vid&0001004c_pid&026c` (Bluetooth).
2. Path -> instance id: drop `\\?\`, cut at `#{`, replace `#` with `\`. Then `CM_Locate_DevNodeW` and `CM_Get_Parent`.
3. On the **parent**, read `CM_DRP_LOWERFILTERS` and `CM_DRP_SERVICE`. Today: service `HidUsb`, no filters.

| Found on the parent | Meaning |
|---|---|
| no filter, `HidUsb` / `HidBth` | stock: no fn, no Eject |
| `KeyMagic2` | Apple driver: read `OSXFnBehavior`, use the table below |
| `MagicKeyboard` [S] | Magic Utilities: leave the top row to it and say so in settings |
| `AppleKeyboardFilter` [S] | fn arrives as F23: treat F23 as fn |
| `WUDFRd` with `mshidumdf` | a UMDF driver such as MagicFn: leave the top row to it |

Repeat on `WM_DEVICECHANGE`; USB and Bluetooth are separate device nodes with separate filters.

**What the app sees with KeyMagic2** [S/B, needs a live test]. fn alone never arrives as a key, only its results:

| Press | OSXFnBehavior = 0 | OSXFnBehavior = 1 |
|---|---|---|
| F1, F2 | VK_F1, VK_F2 | consumer usage 0x70 / 0x6F, probably no VK event |
| fn+F1, fn+F2 | consumer usage 0x70 / 0x6F | VK_F1, VK_F2 |
| F3-F6, with or without fn | VK_F3-F6, **identical** | the same |
| F7-F12 | VK_F7-F12 | media and volume keys |
| fn+F7-F12 | media and volume keys | VK_F7-F12 |
| fn+arrows, backspace, return | Home/End/PgUp/PgDn, Delete, Insert | the same |
| F14, F15, F16 | Print Screen, Scroll Lock, Pause | the same |

**Cooperation rule.** Ask for `OSXFnBehavior = 0` (an HKLM write, so only on a clear user action, then reconnect the keyboard) and keep one mapping in our app:
- Media mode: plain F-key -> our media action. Media or brightness event *from the Apple consumer collection* -> the matching real F-key, because it means fn was held.
- Standard mode: plain F-key passes. Media event passes, except brightness, which we carry out ourselves.
- fn+F3 and fn+F4 cannot be told apart from F3 and F4. Say so in the settings text.
- To tell Apple media events from another keyboard's, register Raw Input for 0x0C:0x01 with `RIDEV_INPUTSINK` and check the device. MagicKeyHelper reports the hook runs *before* `WM_INPUT`, so the hook cannot wait for that answer. Simplest safe rule: convert only while no other keyboard with media keys is attached.
- MagicKeyHelper reports that a new USB port can reset `OSXFnBehavior` to 1. Re-read it on every arrival.

**Idea to try only if that driver is ever installed** [B]: `KeymapFn` is plain registry data. Adding pairs such as F3 -> F21 might give fn+F3 its own key code.

## 3. What Windows delivers with no driver

Measured with `topprobe keys` (hid.dll and the current US layout) and `topprobe kparse` (calls the pure translation function inside this build's `hidparse.sys`, the one `kbdhid.sys` imports). This is the translation, not a live key press.

| Key | HID usage | Scan code | Virtual key |
|---|---|---|---|
| F1-F10 | 07:3A-43 | 3B-44 | 0x70-0x79 |
| F11, F12 | 07:44, 45 | 57, 58 | 0x7A, 0x7B |
| F13 | 07:68 | 64 | VK_F13 0x7C |
| F14 | 07:69 | 65 | VK_F14 0x7D |
| F15 | 07:6A | 66 | VK_F15 0x7E |
| F16 | 07:6B | 67 | VK_F16 0x7F |
| F17 | 07:6C | 68 | VK_F17 0x80 |
| F18 | 07:6D | 69 | VK_F18 0x81 |
| F19 | 07:6E | 6A | VK_F19 0x82 |
| **Eject** | 0C:B8 | **none**: status 0xC0110009, empty output | **no event** |
| **fn** | FF:03 | **none**: same status | **no event** |
| Keypad `=` | 07:67 | 59 | **VK_CLEAR 0x0C**, not `=` |
| Keypad Clear | 07:53 | 45 | VK_NUMLOCK 0x90 |

- The F-keys carry no E0 prefix, so expect the extended flag to be clear in the hook.
- The top row should always arrive as F1-F12, never as media keys. The mapping is the host's job (1.1), but confirm it live: the consumer collection declares play/next/previous, and I do not know when the keyboard uses it.
- **Keypad `=` types nothing useful on Windows.** Map scan code 0x59 + VK_CLEAR (not extended) to `=`. Do not match on VK_CLEAR alone: keypad 5 with NumLock off gives it too, with scan code 0x4C.
- Keypad Clear toggles NumLock. On a Mac it clears. Decide whether to swallow it.

## 4. Top-row behaviour

| Key | Media mode (default) | Repeats while held? |
|---|---|---|
| F1 / F2 | brightness down / up | yes |
| F3 | Task View | no |
| F4 | Start menu | no |
| F5 / F6 | blank keycaps: pass through as F5 / F6 | as normal |
| F7 / F8 / F9 | previous / play-pause / next | no |
| F10 | mute | no |
| F11 / F12 | volume down / up | yes |
| F13-F19 | pass through | as normal |

Rules:
- Decide the action at key-down, remember it per key, and swallow the matching key-up even if the mode changed in between. Otherwise keys stick.
- Swallow auto-repeat of non-repeating keys. Low-level hooks do not flag repeats, so track "already down" yourself.
- **Suggestion, needs a decision:** apply media actions only to the bare key, plus option+shift for quarter steps as on a Mac. With ctrl, option or cmd held, pass the real F-key. That keeps Alt+F4 and Ctrl+F5, which matters because there is no fn.
- **Open question:** "all keyboards" was decided for shortcuts, but only the Apple keyboard has these legends. A low-level hook cannot see which keyboard sent a key. Options: (a) remap the top row everywhere; (b) remap it only while an Apple keyboard is connected. I suggest (b). It still affects the second keyboard while both are plugged in.

## 5. Media actions

### 5.1 Brightness: what the monitors do [M]

| | DELL P3425WE (HDMI, primary) | HP 27f 4k (DisplayPort) |
|---|---|---|
| `GetPhysicalMonitorsFromHMONITOR` | ok, 0.19 ms, **handle = 0** | ok, 0.17 ms, **handle = 0** |
| `GetMonitorCapabilities` | ok, **1.78 s**, 0x1C17 | **fails after 2.10 s**, 0xC02625DC = `MCA_UNSUPPORTED_MCCS_VERSION` |
| `GetMonitorBrightness` | 0/100/100, 58-69 ms | 0/100/100, 54-63 ms |
| VCP 0x10 read | 100 of 100, 57 ms | 100 of 100, 65 ms |
| Capabilities string | 1.85 s, MCCS 2.1, lists 10 | 1.84 s, MCCS 2.2, lists 10 |
| Unsupported code | 0xC0262584 `DDCCI_VCP_NOT_SUPPORTED` | same |

- 80 open-read-close cycles over both monitors: 0 failures, 79 ms average.
- Reading both in parallel was not faster than one after the other (164-250 ms against 148-176 ms), so the driver serialises them. **Use one DDC thread.**
- HDR is off on both. SDR white level is 80 nits.
- `WmiMonitorBrightness` returns "Not supported": no laptop panel.
- Both are at 100 %, so a first test should go **down**.
- **Writing was not tested.** Microsoft says a set takes about 50 ms [D] https://learn.microsoft.com/en-us/windows/win32/api/highlevelmonitorconfigurationapi/nf-highlevelmonitorconfigurationapi-setmonitorbrightness and warns that many monitors implement the standard only partly.

### 5.2 Brightness: design

- One worker thread fed by a channel. The hook only sends `Step(+-4)`; it never calls DDC.
- Key repeat is faster than DDC. Drain the channel, add up the steps, write once. This also limits writes, since some monitors store each value [B].
- 16 steps like a Mac; option+shift = quarter steps.
- Cache the value. Re-read after 5 s idle, because the monitor's own buttons may have changed it.
- Which display: the one under the pointer. Possible later setting: all displays.
- Show the indicator **before** the write, with the target value.
- Failures: three tries with growing pauses. On 0xC026258C (invalid handle) or 0xC026258D (monitor gone), reopen once. If it still fails, show "This display does not support brightness control" instead of doing nothing.
- Drop cached handles on `WM_DISPLAYCHANGE`, `WM_DEVICECHANGE` and resume (`PBT_APMRESUMEAUTOMATIC`), and expect the first tries after waking to fail [B].
- With HDR on, monitors often lock brightness [B]. Treat it as the failure case.
- Laptop panels: not needed on this PC. If added later: `root\WMI`, `WmiMonitorBrightness.CurrentBrightness`, then `WmiMonitorBrightnessMethods.WmiSetBrightness(timeout, percent)`. Try it only if that class returns an instance.

### 5.3 Brightness worker (compiled, step arithmetic tested, not run)

```rust
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};
use std::{mem::zeroed, ptr::*};
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

pub enum Msg {
    /// In 64ths of the range: 4 = one Mac step (1/16), 1 = the option+shift quarter step.
    Step(i32),
    /// WM_DISPLAYCHANGE, resume from sleep, monitor arrival or removal.
    Invalidate,
}

/// What the on-screen indicator needs. `level` is None when this display refuses DDC/CI.
pub struct Shown { pub monitor: isize, pub level: Option<f32> }

struct Mon { h: HMONITOR, phys: PHYSICAL_MONITOR, cur: i64, max: i64, read_at: Instant }
impl Drop for Mon { fn drop(&mut self) { unsafe { DestroyPhysicalMonitors(1, &self.phys); } } }

const VCP_BRIGHTNESS: u8 = 0x10;

impl Mon {
    fn open(h: HMONITOR) -> Option<Mon> {
        unsafe {
            let mut n = 0;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(h, &mut n) == 0 || n == 0 { return None; }
            let mut v: Vec<PHYSICAL_MONITOR> = vec![zeroed(); n as usize];
            if GetPhysicalMonitorsFromHMONITOR(h, n, v.as_mut_ptr()) == 0 { return None; }
            // Mirrored panels share one HMONITOR; keep the first and free the rest.
            if n > 1 { DestroyPhysicalMonitors(n - 1, v.as_ptr().add(1)); }
            // Do NOT test hPhysicalMonitor for null: both displays here return handle 0 and work.
            let mut m = Mon { h, phys: v[0], cur: 0, max: 0, read_at: Instant::now() };
            m.read().then_some(m)
        }
    }
    fn read(&mut self) -> bool {
        for i in 0..3 {
            let (mut c, mut x) = (0, 0);
            // Skips GetMonitorCapabilities on purpose: about 2 s here, and it fails on the HP although VCP 0x10 works.
            if unsafe { GetVCPFeatureAndVCPFeatureReply(self.phys.hPhysicalMonitor, VCP_BRIGHTNESS, null_mut(), &mut c, &mut x) } != 0 && x > 0 {
                (self.cur, self.max, self.read_at) = (c as i64, x as i64, Instant::now());
                return true;
            }
            std::thread::sleep(Duration::from_millis(40 << i));
        }
        false
    }
    fn write(&mut self, v: i64) -> bool {
        for i in 0..3 {
            if unsafe { SetVCPFeature(self.phys.hPhysicalMonitor, VCP_BRIGHTNESS, v as u32) } != 0 { self.cur = v; return true; }
            if matches!(unsafe { GetLastError() }, 0xC026_258C | 0xC026_258D) { return false; } // handle gone: reopen
            std::thread::sleep(Duration::from_millis(40 << i));
        }
        false
    }
}

pub fn monitor_under_pointer() -> HMONITOR {
    unsafe { let mut p = zeroed(); GetCursorPos(&mut p); MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) }
}

/// The only thread that talks DDC/CI: reads on two displays took no less time in parallel than in series.
pub fn worker(rx: Receiver<Msg>, show: impl Fn(Shown)) {
    let mut open: Vec<Mon> = vec![];
    while let Ok(first) = rx.recv() {
        // Key repeat is faster than DDC, so take everything that is waiting and write once.
        let (mut delta, mut stale) = (0, false);
        for m in std::iter::once(first).chain(rx.try_iter()) {
            match m { Msg::Step(d) => delta += d, Msg::Invalidate => stale = true }
        }
        if stale { open.clear(); }
        if delta == 0 { continue; }
        let h = monitor_under_pointer();
        for attempt in 0..2 {
            let i = match open.iter().position(|m| m.h == h) {
                Some(i) => i,
                None => match Mon::open(h) { Some(m) => { open.push(m); open.len() - 1 } None => { show(Shown { monitor: h as isize, level: None }); break; } },
            };
            let m = &mut open[i];
            // The monitor's own buttons may have changed it since.
            if m.read_at.elapsed() > Duration::from_secs(5) && !m.read() { open.remove(i); continue; }
            let q = (m.cur * 64 + m.max / 2) / m.max;
            let q = if delta % 4 == 0 { (q + delta as i64).div_euclid(4) * 4 } else { q + delta as i64 }.clamp(0, 64);
            let target = (q * m.max + 32) / 64;
            show(Shown { monitor: h as isize, level: Some(q as f32 / 64.0) }); // before the slow write
            if target == m.cur || m.write(target) { m.read_at = Instant::now(); break; }
            open.remove(i);
            if attempt == 1 { show(Shown { monitor: h as isize, level: None }); }
        }
    }
}

```

### 5.4 On-screen indicator

| Option | Judgement |
|---|---|
| Own small window | **Use this.** Same look for brightness on both monitors, no undocumented calls |
| Windows' brightness flyout (`IFlyoutDisplay`, service 41F9D2FB-7834-4AB6-8B1B-73E74064B465 from the immersive shell; used by MagicKeyHelper) | Undocumented, and it shows Windows' own brightness level, which does not exist on this PC [B]. Reject |
| Volume | Send the volume keys. Windows then shows its own volume flyout [B, long-standing behaviour]. Do not draw a second one |

Window: `WS_POPUP` with `WS_EX_LAYERED | TRANSPARENT | NOACTIVATE | TOOLWINDOW | TOPMOST`, always `SWP_NOACTIVATE`, hide after about 1.2 s with the timer restarted on every press. Use `WDA_EXCLUDEFROMCAPTURE` so it stays out of screenshots. The app must be per-monitor DPI aware (v2): a DPI-unaware probe saw the 3440 px display as 2752 px wide, which is 125 % scaling [M]. Place it on the monitor being changed.

### 5.5 Indicator window (compiled, not run)

```rust
use std::ptr::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const HIDE: usize = 1;

/// Create once at start-up on the UI thread, reuse for every brightness press. Never takes focus or clicks.
pub unsafe fn create(class: *const u16) -> HWND {
    let w = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class, null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), GetModuleHandleW(null()), null());
    // Keeps the indicator out of our own screenshots.
    SetWindowDisplayAffinity(w, WDA_EXCLUDEFROMCAPTURE);
    w
}

pub unsafe fn show(w: HWND, x: i32, y: i32, cx: i32, cy: i32) {
    SetWindowPos(w, HWND_TOPMOST, x, y, cx, cy, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    SetTimer(w, HIDE, 1200, None); // same id restarts the countdown on every press
}

pub unsafe extern "system" fn proc(w: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match m {
        WM_TIMER if a == HIDE => { KillTimer(w, HIDE); ShowWindow(w, SW_HIDE); 0 }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(w, m, a, b),
    }
}
```

### 5.6 Task View, Start menu, volume, media

- **Task View:** inject Win down, Tab down, Tab up, Win up in **one** `SendInput` call.
  Do not use `explorer.exe shell:::{3080F90E-D7AD-11D9-BD95-0000947B0257}`: that class is **not registered** on this build [M].
- **Start menu:** inject a Win tap. Because our hook swallows the physical Win key completely, Windows only ever sees our injected tap, so it looks like a clean one [B].
  Fallback without keys: `DefWindowProcW(own_hwnd, WM_SYSCOMMAND, SC_TASKLIST, 0)`. `SC_TASKLIST` "activates the Start menu", and any system command may be issued by passing `WM_SYSCOMMAND` to `DefWindowProc` [D] https://learn.microsoft.com/en-us/windows/win32/menurc/wm-syscommand . Whether it still opens the Windows 11 menu needs a live test.
- **Our own events must pass our own hook.** Set a private value in `dwExtraInfo`, and let events carrying it through at the very top of the hook. Do not let *all* injected events through on `LLKHF_INJECTED`: remote-control tools and on-screen keyboards inject too.
- **Never call `SendInput` inside the hook callback.** It re-enters the hook chain. One project reports that with another hook ahead of it, both stalled until the hook time limit and the Start menu opened (https://github.com/HuhDept/WinRust/pull/1294). Post to a worker.
- **Shift, ctrl or option physically down** changes the injected chord (shift+Win+Tab is something else). If F3 or F4 is allowed with modifiers, release them first and restore them after.
- **Start and Task View toggle.** A second press closes them, as on a Mac.
- **Volume and media:** inject `VK_VOLUME_MUTE/DOWN/UP`, `VK_MEDIA_PREV_TRACK/PLAY_PAUSE/NEXT_TRACK` with the extended flag. Windows steps volume by 2 %, a Mac by about 6 %. To match a Mac, send three taps per press or use `IAudioEndpointVolume`, which then needs our own indicator. Start with single taps.
- **UIPI:** running as administrator lets injection reach elevated windows. Without it, injection into an elevated foreground window is refused, so check the return value. The sign-in screen and UAC desktop are out of reach either way.

### 5.7 Injection code (compiled, not run)

```rust
use std::mem::{size_of, zeroed};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Marks our own injected events. The hook must let any event carrying it straight through.
pub const TAG: usize = 0x4D42_5701;

fn ev(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let ext = matches!(vk, VK_LWIN | VK_RWIN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_DELETE | VK_INSERT) || (0xA6..=0xB7).contains(&vk);
    let mut i: INPUT = unsafe { zeroed() };
    i.r#type = INPUT_KEYBOARD;
    i.Anonymous.ki = KEYBDINPUT {
        wVk: vk,
        wScan: unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 },
        dwFlags: if ext { KEYEVENTF_EXTENDEDKEY } else { 0 } | if up { KEYEVENTF_KEYUP } else { 0 },
        time: 0,
        dwExtraInfo: TAG,
    };
    i
}

/// One SendInput call, so nothing can be interleaved. Call from the worker thread, never inside the hook.
pub fn chord(keys: &[VIRTUAL_KEY]) -> bool {
    let v: Vec<INPUT> = keys.iter().map(|&k| ev(k, false)).chain(keys.iter().rev().map(|&k| ev(k, true))).collect();
    unsafe { SendInput(v.len() as u32, v.as_ptr(), size_of::<INPUT>() as i32) == v.len() as u32 }
}

pub fn mission_control() -> bool { chord(&[VK_LWIN, VK_TAB]) }
pub fn media(vk: VIRTUAL_KEY) -> bool { chord(&[vk]) } // VK_VOLUME_*, VK_MEDIA_*

/// Launchpad: Win tap, and if injection is refused the documented system command.
pub fn start_menu(own_window: HWND) {
    if !chord(&[VK_LWIN]) {
        unsafe { DefWindowProcW(own_window, WM_SYSCOMMAND, SC_TASKLIST as usize, 0); }
    }
}
```

## 6. Pitfalls, short list

1. `hPhysicalMonitor == 0` is a working handle here. Do not null-check it.
2. `GetMonitorCapabilities` blocks for about 2 s and wrongly rejects the HP.
3. DDC in the hook, or on the UI thread, freezes typing or the window.
4. Swallowing a key-down but not its key-up, or the reverse after a mode switch, leaves keys stuck.
5. fn+F3 / fn+F4 stay indistinguishable even with Apple's driver.
6. With Apple's driver, F14-F16 become Print Screen, Scroll Lock and Pause. Screenshot shortcuts must not treat that Print Screen as theirs.
7. Never stack two fn drivers. KeyMagic2 under a UMDF USB driver is reported to blue-screen.
8. Smart App Control may block our unsigned program if it starts enforcing. Signing with a certificate from a trusted public authority is the documented way out https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview . Settings should be able to explain this if the app stops starting.
9. The Bluetooth and USB connections are separate devices. Match both ID forms: `VID_05AC` and `VID&0001004C`.

## 7. Live tests that need the user

1. **fn and Eject:** run `<scratchpad>/research/topprobe/target/release/topprobe.exe fnwatch 20`, then press fn, fn+F1, F7, F8, Eject. It cannot see typed keys. Expected: "0 reports". Any line at all would reopen section 1. Repeat over Bluetooth.
2. **F13-F19 and keypad `=`** in a key viewer: expect the values in section 3.
3. **Brightness writes** on both monitors, starting downwards, then after sleep and after unplugging a monitor.
4. **Task View and Start** from the injected chords while our hook swallows Win, with a normal and an elevated window in front. Also `SC_TASKLIST`.
5. **Volume keys** show the Windows flyout.
6. Only if the user chooses Apple's driver: signature and Memory Integrity check before installing, then the table in 2.6. Keep the second keyboard plugged in.
