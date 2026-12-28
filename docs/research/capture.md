# Screenshots and Quick Look: research notes

Date 2026-12-27, Windows 11 build 26300, RTX 5070 Ti, rustc 1.101, `windows` crate 0.101.0.
Labels: **[M]** measured on this PC, **[D]** documented (URL), **[S]** read in another project's source, **[B]** believed, not verified.
Prototype sources: `<scratchpad>/research/cap-proto/src/` (`cargo run --release --bin <name>`; the `target` folder was deleted, rebuild takes under a minute).

**All measurements were made from a normal, UNELEVATED process.** This session is not elevated and UAC was off limits, so nothing about elevated behaviour below is measured.

---

## 0. Read this first

1. **There are two monitors, not one [M].** DELL P3425WE 3440x1440 at 125 % (primary, origin 0,0) and HP 27f 4k 3840x2160 at 150 % at (-3840,-325). Virtual screen is 7280x2160 with negative coordinates, mixed DPI, and corners that belong to no monitor. Either the brief is out of date or the second screen comes and goes. Build for N monitors.
2. **PowerToys 0.103 is installed with Peek enabled and "Space to activate" turned on [M]** (`%LOCALAPPDATA%/Microsoft/PowerToys/Peek/settings.json`, `EnableSpaceToActivate: true`). It was not running and is not set to run at startup. If the user starts it, Space opens Peek too, because Peek does not consume the key [S]. Detect `PowerToys.Peek.UI.exe` and say so in settings.
3. **Put all of this in an unelevated helper process**, not in the elevated hook process. Section 1.
4. **DXGI duplication's first frame is empty (black).** Skip frames until `LastPresentTime != 0`. Section 2.2.
5. **Space must be decided by an allow-list of focus**, not a block-list. Section 5.3.

---

## 1. Process layout (recommended)

```
MacButWindows.exe  (elevated, scheduled task)      hooks, key injection, window commands, tray
   |  named pipe, tiny fixed-size messages
   v
MacButWindows.exe --agent  (medium, unelevated)    Explorer COM, Quick Look window, screenshot overlay,
   |                                               clipboard, saving PNG, launching apps
   |  inherited handles: 1 read-only file + 1 shared section
   v
MacButWindows.exe --decode  (AppContainer, no capabilities, job object)   WIC, SVG, PDF
```

Why the helper rather than the elevated process:

| Reason | Basis |
|---|---|
| Image/PDF/video parsing and third-party shell extensions never run as admin | design |
| "A process elevated by using the UAC mechanism does not load per-user classes during COM activations", so per-user shell extensions and codecs differ under elevation | [D] https://learn.microsoft.com/en-us/windows/win32/com/the-com-elevation-moniker |
| COM callbacks from Explorer (medium) into a high-integrity sink need a custom security descriptor with a mandatory label | [D] same page for the label mechanism; [B] that the default blocks it |
| GPU driver DLLs and overlay DLLs stay out of the hook process; a GPU stall cannot delay the keyboard hook | design |
| An elevated process writing files into a user-writable folder can be redirected with a junction | [B], well-known class of bug |
| Everything measured here was measured at medium integrity, so it applies to the helper directly | [M] |

If the helper dies, keys keep working. Restart it with back-off.

### 1.1 Starting the helper unelevated from the elevated process
Documented by Raymond Chen, not testable here without UAC:
- **Preferred:** `GetShellWindow` -> pid -> `OpenProcess(PROCESS_CREATE_PROCESS)` -> `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` -> `CreateProcessW(EXTENDED_STARTUPINFO_PRESENT)`. [D] https://devblogs.microsoft.com/oldnewthing/20190425-00/?p=102443 . Commenters there report the child inherits the elevated environment block and an awkward token descriptor, so pass a fresh environment (`CreateEnvironmentBlock` with Explorer's token).
- Alternative: ask Explorer to run it: desktop `IShellView` -> `GetItemObject(SVGIO_BACKGROUND)` -> `Application` -> `IShellDispatch2::ShellExecute`. [D] https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643
- If Explorer is not running yet at logon, wait for `GetShellWindow() != 0`.

### 1.2 Pipe
- Give the pipe an explicit SDDL: user SID read/write, Administrators and SYSTEM full. The default descriptor of an elevated token would lock the medium helper out [B].
- Check `GetNamedPipeClientProcessId` equals the helper just launched. Any medium process of the user could otherwise connect. Treat all input as untrusted: fixed-size messages, enums only, no paths or commands that the elevated side acts on.
- Elevated -> helper: `QuickLookToggle`, `QuickLookClose`, `SelectionMayHaveChanged`, `Shot{mode, dest}`, `OverlayKey{Space|Esc|ShiftDown|...}`.
- Helper -> elevated: `QuickLookOpen(bool)`, `OverlayActive(bool)`. These change what the hook swallows. Clear both when the pipe breaks, or Space/Esc stay dead.

---

## 2. Screen capture

### 2.1 Timings [M], in memory only (`cap.rs`)

| Method | 3440x1440 | 3840x2160 | Notes |
|---|---|---|---|
| GDI `BitBlt` to DIB section | 38-98 ms, typically ~50 | 82-127 ms | whole 7280x2160 desktop 139-191 ms |
| GDI + `CAPTUREBLT` | 43-61 ms | 82-95 ms | no visible difference in cost |
| DXGI duplication, device warm, incl. CPU readback | **12-16 ms** (first 30) | **27-32 ms** | |
| Windows.Graphics.Capture, monitor | 174-274 ms | not run | almost all is time to first frame |
| Windows.Graphics.Capture, single window 1408x793 | 56 ms | | |
| `PrintWindow(PW_RENDERFULLCONTENT)`, same window | 20 ms | | content was complete for Explorer |

Creating the D3D11 device: 505 ms the very first time today, then 95-252 ms in later processes. A live device costs about 55 MB private bytes; dropping it returns to about 21 MB [M] (`d3d.rs`).

Correctness in SDR: GDI, DXGI and WGC gave identical pixels except 112 of 4,953,600 (live screen changed between shots). GDI returned alpha 255 everywhere [M].

**Recommendation: DXGI duplication first, GDI `BitBlt` as fallback, WGC only for the picked window.**
- Create the D3D11 device in the helper when it starts and keep it warm. If 55 MB matters, create it on demand and accept 100-250 ms once.
- Fall back to GDI on any error or after 100 ms without a presented frame.
- WGC for monitors is an order of magnitude slower to the first frame.

### 2.2 The black first frame [M] (`dupf.rs`)
Straight after `DuplicateOutput1`, the first `AcquireNextFrame` returned in 0-1 ms with `LastPresentTime == 0` and `AccumulatedFrames == 0`. Over 48 attempts on both monitors, no such frame matched the screen; in the 8 attempts printed in detail it was **100 % black**. A frame with `LastPresentTime != 0` followed 3-25 ms after creation (in a few attempts only after a second empty one) and matched GDI 100 % in those 8. It never timed out.

```rust
let dup = output5.DuplicateOutput1(&dev, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])?;   // add R16G16B16A16_FLOAT when HDR/WCG is active
let deadline = Instant::now() + Duration::from_millis(100);
loop {
    let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
    dup.AcquireNextFrame(50, &mut info, &mut res)?;          // timeout or any error -> GDI fallback
    if info.LastPresentTime != 0 { /* CopyResource to our own texture, then ReleaseFrame */ break; }
    dup.ReleaseFrame()?;
    if Instant::now() > deadline { return gdi_fallback(); }
}
```

Limits [D] https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput : one duplication per output per process; four processes per session by default (`DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`); the secure desktop (UAC, lock screen) needs LocalSystem; the device must come from the adapter that owns the output; one duplication per output, no cross-output sync. Release the duplication as soon as the frame is copied.

### 2.3 HDR and wide colour
State now [M] (`disp.rs`, `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2`, type 15): both monitors `activeColorMode = 0 (SDR)`, 8 bpc, value `0b1000101`. By my reading of the header bits, that is wide colour supported but off, and **HDR not supported on either monitor**. The older `..._ADVANCED_COLOR_INFO` reports "supported" here, so do not use it to infer HDR.

So HDR cannot be tested on this PC. Write the path, keep it small:
- [D] https://learn.microsoft.com/en-us/windows/win32/direct3darticles/high-dynamic-range : in HDR the desktop is composed as FP16 scRGB with 1.0 = 80 nits. In SDR Advanced Color (automatic colour management) 1.0 = the display's white. The same page names `DuplicateOutput1` and WGC as the capture APIs that keep the pixels, and says tone mapping is up to the app. `IDXGIOutput6` cannot tell WCG from plain SDR, so use the DISPLAYCONFIG call.
- [D] SDR white in nits = `SDRWhiteLevel / 1000 * 80`: https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-displayconfig_sdr_white_level
- Per pixel: `lin = scRGB / (SDRWhiteLevel/1000)` in HDR (divide by 1 in WCG) -> clamp to 0..1 -> sRGB curve -> 8 bit. Simple clipping keeps the ordinary desktop exact and only clips HDR highlights. A tone curve can come later.
- `DuplicateOutput1` converts to a listed format if the desktop's own is not listed, and asks that BGRA8 always be listed. [D] https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_5/nf-dxgi1_5-idxgioutput5-duplicateoutput1

### 2.4 Protected content
- Windows using `WDA_MONITOR` appear blank and `WDA_EXCLUDEFROMCAPTURE` windows do not appear at all. The affinity can only be set by the owning process. [D] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity . Do not try to work around it.
- DXGI reports masked DRM content in `ProtectedContentMaskedOut` (it was false here [M]). Show a small "protected content was left out" note if set.
- Our own Quick Look window and any toast should not set exclusion: a Mac captures Quick Look too.

### 2.5 Yellow capture border [M] (`border.rs`)
The docs say borderless needs consent through `RequestAccessAsync` and a packaged capability: https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.isborderrequired . Measured here from an unpackaged exe with no consent call: with `SetIsBorderRequired(false)`, **0 of 37,848** edge pixels changed during capture; with `true`, 18,960 changed. So borderless works on this build. It contradicts the documentation, so keep treating failure as non-fatal.

### 2.6 DPI
- Manifest: PerMonitorV2. Do everything in physical pixels. No scaling anywhere in the capture path.
- One overlay window per monitor. A window has one DPI, and a single window over the virtual screen would be scaled for one monitor only.
- Read monitor rectangles from `DXGI_OUTPUT_DESC.DesktopCoordinates` at the moment of the shot. Never cache them.

---

## 3. Area selection overlay

**Freeze first, then show.** On the hotkey: capture every monitor, then show one borderless topmost window per monitor displaying that frame dimmed. Menus and tooltips stay in the picture, the overlay can never be in the shot, and the result is exactly what the user saw. macOS does not freeze the picture during area selection [B]; the difference is only visible over moving content.

Window: `WS_POPUP`, `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`, `SW_SHOWNOACTIVATE`. No focus change, so the app underneath keeps its state. Keys come from the hook through the pipe (`OverlayKey`), so focus is not needed. Mouse comes in normally because the overlay covers everything.

Drawing: D3D11 + Direct2D on a flip-model swap chain, keeping the frozen texture on the GPU. Offscreen test at 3840x2160 (frame + 4 dim rectangles + outline, waiting for the GPU): **median 0.1-2.1 ms, worst 11.5 ms** [M]. Uploading a 4K frame from CPU memory (GDI fallback) 6-12 ms [M]. Redraw only on mouse move, with waitable swap chain and latency 1.

Behaviour to copy from the Mac [D] (Apple's page covers the first three; the rest is from Macworld and others: https://support.apple.com/guide/mac-help/take-a-screenshot-mh26782/mac , https://www.macworld.com/article/3520996/how-to-take-better-screenshot-selections-in-macos.html ):

| Input | Effect |
|---|---|
| move | crosshair with live x, y next to it |
| drag | outline with live width x height |
| Space before dragging | switch to window picking; Space again goes back |
| Space held while dragging | move the selection, size fixed |
| Shift while dragging | lock one axis |
| Option while dragging | resize from the centre |
| Option + click on a window | leave the shadow out |
| Esc, or right click [B] | cancel |

Space therefore has **two meanings**: toggle window mode when the button is up, move the selection when the button is down.

Details:
- Swallow Space, Esc, Shift and Option for the duration, with their key-ups. The hotkey itself contains Option/Shift/Cmd, which may still be held when dragging starts: only count Shift and Option after they have been released once.
- Under 3x3 px (a plain click) = cancel, no file.
- Clamp the drag to the monitor where it started. That avoids mixed-DPI and missing-corner cases.
- Edges are half-open: `width = right - left`. The pixel under the crosshair at release is included.
- Cancel if `WM_DISPLAYCHANGE` arrives, the session locks, or a desktop switch (UAC) happens.
- Set a 60 s limit after which the overlay closes itself, so a bug can never leave the screen covered.

### 3.1 Window picking (`win.rs`)
`EnumWindows` + filters over 256 top-level windows took **0.29 ms** [M]; 10 were visible and not cloaked. Take the list at the same moment as the frozen frame, so that Z-order and picture agree.

Bounds must come from `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`. `GetWindowRect` includes invisible resize borders. At 125 % [M]:

| Window | rect minus frame (L,T,R,B) |
|---|---|
| Explorer, normal | 8, 0, 8, 8 |
| Chrome-type, normal | 8, 0, 8, 8 |
| maximised Firefox / Chrome-type | 9, 9, 9, 9 |
| taskbar, tool windows | 0, 0, 0, 0 |

Filter, in order: visible; not minimised; `DWMWA_CLOAKED == 0`; frame not empty; not `WS_EX_TRANSPARENT`; not our own; **and skip full-screen overlay windows**. The NVIDIA overlay (`CEF-OSC-WIDGET`) is a visible, uncloaked tool window of 3439x1440 that is *not* `WS_EX_TRANSPARENT` [M]; without a rule it wins every hit test. Rule: skip `WS_EX_TOOLWINDOW` windows covering 95 % or more of a monitor, except `Shell_TrayWnd`, `Shell_SecondaryTrayWnd` and `Progman`. Also skip 0x0 windows (`XamlExplorerHostIslandWindow_WASDK` [M]). `Progman` is the desktop and spans both monitors, so clip it to the monitor under the mouse.

Taking the picked window:
1. **WGC `CreateForWindow`** at click time. Content is complete even if covered. Item size equalled the extended frame bounds exactly (1408x793) [M]. **Rounded corners come with real alpha**: diagonal alpha values from the corner 20, 23, 29, 163, 255 [M], so no radius arithmetic is needed. The 1 px border row is also partly transparent (alpha about 124) [M].
2. Fallback: crop the frozen frame to the frame bounds. Corners then show the background; mask with a radius of 8 px at 96 DPI [B].
- Pixels are premultiplied [B]; un-premultiply before PNG encoding.
- For the clipboard bitmap without alpha, composite over white first. For PNG keep alpha.
- WGC does not include the shadow. A Mac adds one. Suggest drawing a soft shadow (blur about 28 px, offset y 14, 45 % black, scaled by DPI) as a later addition; plain transparent corners in v1.
- Maximised windows have square corners.

### 3.2 Whole screen (shift+cmd+3)
Capture all monitors in parallel. macOS writes one file per display [B]. With two monitors, `ctrl+shift+cmd+3` cannot put two images on the clipboard in a useful way. Suggest: files, one per monitor; clipboard, the monitor under the mouse pointer. **Decision for the architect or user.**
The mouse pointer is left out by all three methods as used here, as on a Mac by default [B].

---

## 4. Encoding, saving, clipboard

### 4.1 PNG at 3440x1440 [M] (`pngb.rs`, best of 3)

| Encoder | real desktop | size | noisy gradient (photo-like) | size |
|---|---|---|---|---|
| `png` 0.18 `Fastest` | 7.0 ms | 1.60 MB | 24 ms | 7.96 MB |
| **`png` 0.18 `Fast`** | **7.8 ms** | **0.80 MB** | **29 ms** | 7.61 MB |
| `png` 0.18 `Balanced` | 69 ms | 0.42 MB | 1202 ms | 4.27 MB |
| `png` 0.18 `High` | 229 ms | 0.41 MB | 4258 ms | 3.93 MB |
| own parallel strips, zlib 3 | 17 ms | 0.54 MB | 43 ms | 4.03 MB |
| WIC, default filter | 87 ms | 0.48 MB | | |
| WIC, filter None | 36 ms | 0.57 MB | | |

BGRA to RGB swizzle: 1.4 ms with rayon. **Use the `png` crate, `Compression::Fast`, RGB for opaque shots and RGBA for windows.** Nothing custom is needed. If small files matter, re-encode saved files at `Balanced` on a background thread afterwards. Write an `sRGB` chunk.

### 4.2 Folder and name
- `SHGetKnownFolderPath(FOLDERID_Screenshots = {b7bede81-df94-4682-a7d8-57a52620b86f}, KF_FLAG_CREATE)`. Resolves to `Pictures\Screenshots` here and exists [M]. Do not build the path by hand, since OneDrive can move it. List of ids: https://learn.microsoft.com/en-us/windows/win32/shell/knownfolderid
- Name: `Screenshot 2026-12-27 at 1.05.33 PM.png` (24-hour form when Windows uses a 24-hour clock). Dots, not colons, which Windows does not allow. On macOS 14+ the space before AM/PM is U+202F, and that character breaks Obsidian and WordPress uploads: https://core.trac.wordpress.org/ticket/62995 , https://forum.obsidian.md/t/68410 . **Use an ordinary space.**
- Second display or name taken: append ` (2)`, using create-new mode so nothing is overwritten.
- Write to a temporary name in the same folder, then rename. Then `SHChangeNotify(SHCNE_CREATE, SHCNF_PATHW)`.
- Save from the helper, so the file is owned by the user and the elevated process never writes to a user folder.
- Tell the user when saving fails. Never fail silently, and do not fall back to the clipboard for a "save" shortcut.

### 4.3 Clipboard
Put exactly two formats, in this order, as plain `HGLOBAL`s:
1. registered format `"PNG"`: the encoded file bytes
2. `CF_DIBV5`: 32 bpp, bottom-up, `BI_BITFIELDS`, alpha mask `0xFF000000`, `LCS_sRGB`, alpha 255

Windows then offers `CF_BITMAP` and `CF_DIB` by itself: enumeration gave `PNG, CF_DIBV5, CF_BITMAP, CF_DIB` [M]; pixels in the synthesised `CF_DIB` were correct [M]. Synthesis is documented, along with "no advantage to placing the conversion formats": https://learn.microsoft.com/en-us/windows/win32/dataxchg/clipboard-formats

| Target | Reads | Basis |
|---|---|---|
| Chrome, Edge, Discord, Slack (Chromium) | `PNG`, else `CF_DIB` | [S] `ui/base/clipboard/clipboard_win.cc` |
| Firefox | `PNG`, else `CF_DIBV5` | [S] `widget/windows/nsClipboard.cpp` |
| Paint, Word, Excel, PowerPoint | `CF_DIB`/`CF_BITMAP`; newer Office also `PNG` | [B] needs a live paste test |
| Explorer folder window | nothing: it pastes files, not bitmaps | [B] |

Pasting into an Explorer window would need a virtual file (`CFSTR_FILEDESCRIPTORW`). Not recommended: some apps would then attach a file instead of an inline picture, and the user asked for "no file".

Timings at 3440x1440 [M] (`clip.rs`): build DIBV5 13 ms, set both 23 ms. Hotkey to clipboard for an area is therefore well under 100 ms on a warm device.

Rules:
- Encode and build **before** `OpenClipboard`. Hold it only for the two `SetClipboardData` calls.
- `OpenClipboard` fails with `0x80070005` Access denied when another program has it [M]. Retry every 5-10 ms for up to 1 s. With a 60 ms holder, it succeeded on try 13 after 66 ms [M]. Chromium does 5 tries 5 ms apart [S].
- Pass a real window handle; `EmptyClipboard` with a null owner makes `SetClipboardData` fail [B].
- No delayed rendering and no `OleSetClipboard`: both keep depending on our process, and OLE objects do not cross integrity levels well [B].
- Leave the history alone. `ExcludeClipboardContentFromMonitorProcessing` would hide it from Win+V [D, same page]; do not set it.

Testing trick: `CreateWindowStationW(NULL)` + `SetProcessWindowStation` gives a private clipboard, works unelevated, and left the user's clipboard sequence number unchanged [M]. Use it for automated tests.

---

## 5. Quick Look: which file, and when

### 5.1 Reading the selection [M] (`expl.rs`)
`CoCreateInstance(ShellWindows, CLSCTX_LOCAL_SERVER)` -> loop `Item(i)` -> `IWebBrowserApp::HWND` == foreground window -> `IServiceProvider::QueryService(SID_STopLevelBrowser, IShellBrowser)` -> `GetWindow` == active tab -> `QueryActiveShellView` -> `IFolderView2::GetSelection`.

**Active tab:** `FindWindowExW(top, NULL, "ShellTabWindowClass", NULL)` returns the first tab window in Z-order, which is the active one. It equalled `IShellBrowser::GetWindow` for the one open window [M]; PowerToys Peek uses the same test [S]. Every tab is a separate `IShellWindows` entry with the same `HWND` [S], so comparing the tab window is required. Only a single-tab window was available, so **several tabs are not yet verified here**.

**Desktop:** `FindWindowSW(empty, empty, SWC_DESKTOP, &hwnd, SWFO_NEEDDISPATCH)` worked and returned `Progman`, 3 items [M].

| Step | cold | warm |
|---|---|---|
| create `ShellWindows` | 60-86 ms | 1.3 ms |
| find window and browser | 128 ms | 1.1 ms |
| view, counts, selection, path | 75 ms | 0.8 ms |
| desktop, everything | 12 ms | 1.0 ms |

Keep the `IShellWindows` object and a warmed STA thread in the helper, and do one dummy query at start.

Item facts: ask `GetAttributes(SFGAO_FOLDER | SFGAO_STREAM | SFGAO_FILESYSTEM)`. A zip is both folder and stream, so treat it as a file. `SIGDN_FILESYSPATH` fails for virtual items (This PC, Recycle Bin); show icon and name for those. Mind OneDrive placeholders: check `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` and show the thumbnail with a "not downloaded" note rather than starting a download [B].

**From an elevated process:** Raymond Chen's documented samples use this same shell automation from elevated programs (link in 1.1), so reading should work, but it was **not tested**. With the helper the question disappears.

### 5.2 What not to do
- **Never `CoCreateInstance(CLSID_ShellBrowserWindow)` on this build.** It returned `E_FAIL` and still left hidden Explorer windows: two calls left five [M]. I closed all five and confirmed only the user's own window remained.
- Do not copy code from QL-Win/QuickLook (GPL-3). PowerToys is MIT.

### 5.3 When does Space mean Quick Look?
Focus classes seen in real use [M] (`focus.rs`, passive):

| Where the focus is | focused window class | parent class |
|---|---|---|
| Explorer file list | `DirectUIHWND` | `SHELLDLL_DefView` |
| Address bar or search box | `InputSiteWindowClass` | `Microsoft.UI.Content.DesktopChildSiteBridge` |
| Navigation tree (from window tree, not seen focused) | `SysTreeView32` | `NamespaceTreeControl` |
| Rename box | `Edit` [B] | not seen, needs a live test |
| Desktop icons | `SysListView32` [B] | `SHELLDLL_DefView` |

`GUITHREADINFO.flags` was 0 and there was no caret while the address/search box had focus [M]: **caret checks do not detect XAML text boxes.** Peek treats any class containing "Edit" or "Input" as typing and adds the blinking-caret test [S]. Earlier Peek versions opened over the rename box (fixed in PowerToys PR 44995).

Use an allow-list, evaluated in the hook at key-down:

```rust
// all must hold, otherwise pass Space through untouched
no_modifiers_down
&& matches!(class(fg), "CabinetWClass" | "Progman" | "WorkerW")
&& GetGUIThreadInfo(tid(fg)) ok
&& matches!(class(focus), "DirectUIHWND" | "SysListView32")
&& class(GetParent(focus)) == "SHELLDLL_DefView"
&& hwndCaret == NULL && flags & (GUI_CARETBLINKING | GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_INMOVESIZE) == 0
&& ms_since_last_character_sent_to_this_window > 1000      // type-to-select: "my file"
```

- Cost: 0.18 ms average, 15.6 ms worst over 95 samples, plain Win32 calls [M]. No COM or UI Automation inside the hook. The limit is 1000 ms at most and a hook that overruns is silently removed: [D] https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc
- An unknown layout fails safe: Space types a space.
- The 1000 ms type-to-select window is a guess [B]. QL-Win also ignores Space shortly after another key [S].
- Swallow the matching key-up and all auto-repeat of a swallowed Space.
- Ctrl+Space and shift+Space keep their Windows meaning.
- Open/Save dialogs (`#32770`) are left out: they are not in `IShellWindows`.

### 5.4 Following the selection
The Quick Look window is shown with `WS_EX_NOACTIVATE` + `SW_SHOWNOACTIVATE`, topmost. **Explorer keeps the focus, so arrow keys move its selection natively** and we only follow.

- The hook passes arrows, Home/End, PgUp/PgDn and letters through and sends `SelectionMayHaveChanged`. The helper re-reads the selection after about 30 ms and 120 ms, and polls every 150 ms while open to catch mouse clicks.
- One poll (focused item + selected count) averaged 2.8 ms [M] against a hidden test window, so polling is cheap, and it only runs while Quick Look is open.
- COM events: `Advise` on `DShellFolderViewEvents` succeeded, but **no `SelectionChanged` arrived** within 250 ms after four programmatic selections [M]. The window was hidden and the selection was made by code, so this is inconclusive. Do not depend on events.
- While open, the hook swallows Space, Esc and cmd+W to close. Return must be ignored rather than start a rename [B on Mac behaviour].
- Close when the foreground window becomes something other than that Explorer window or our own.
- Clicking into the preview (scroll, select text, play) may activate it. Give focus back with `SetForegroundWindow` when it closes. Wheel scrolling over an inactive window works without focus when "Scroll inactive windows" is on [B].
- Decode only the newest request. Number each request, ignore late answers, and kill a decoder that has gone stale.
- Several files selected: show the first with "1 of N" and left/right. Later addition.

---

## 6. Quick Look: rendering

### 6.1 Timings [M] (`prev.rs`, 4000x3000 test pictures scaled to 1333x1000, first/second run)

| Kind | Method | normal | AppContainer |
|---|---|---|---|
| PNG | WIC | 78 / 70 ms | 72 / 69 ms |
| JPEG | WIC | 25 / 20 ms | 19 / 19 ms |
| **HEIC** | WIC + HEVC extension | 289 / 210 ms | **1584 / 1011 ms** |
| TIFF | WIC | 120 / 116 ms | 147 / 158 ms |
| SVG | Direct2D on WARP | 14 / 8 ms | 26 / 24 ms |
| PDF page 1 at 1200 px | `Windows.Data.Pdf` | 210 / 27 ms | 420 / 62 ms |
| MP4 first frame, 720p H.264 | Media Foundation reader | 1178 / 167 ms | 90 / 16 ms |

(The MP4 order is a caching effect: normal ran first. The point is that decoding works in the sandbox.)

WIC decoders installed here [M]: BMP, GIF, ICO, CUR, JPEG, PNG, TIFF, DNG, JPEG XR, DDS, HEIF/AVIF, WebP, camera RAW, JPEG XL. HEIC, WebP, RAW and AVIF depend on Store extensions, all present on this PC. **No SVG.**

Shell thumbnails (`IShellItemImageFactory`, 1024 px) [M]: PNG 163 then 13 ms, JPEG 48 then 11, HEIC 305 then 10, folder 137 then 52, PDF and TXT have no thumbnail (`0x8004B200`), icon instead. SVG took **3.9 s** the first time, probably the PowerToys thumbnail add-in [B]. So always run it on a worker with a time limit.

### 6.2 What to use per type

| Type | Renderer | Where |
|---|---|---|
| images | WIC: first frame, scale during decode, convert to PBGRA; honour EXIF orientation (WIC does not do it by itself [B]); animate GIF later | decoder |
| SVG | **`resvg`** crate. Direct2D has no `<text>`, filters, masks or patterns: [D] https://learn.microsoft.com/en-us/windows/win32/direct2d/svg-support . resvg states nearly no `unsafe` and checks against endless loops [S, its README]. Not benchmarked | decoder |
| PDF | `Windows.Data.Pdf` `LoadFromStreamAsync` -> `RenderWithOptionsToStreamAsync`; pages on demand while scrolling; password-protected -> icon. [D] https://learn.microsoft.com/en-us/uwp/api/windows.data.pdf.pdfdocument | decoder |
| text, code | read at most 2 MB; BOM, else valid UTF-8, else system code page; reject if NUL bytes; DirectWrite, monospace; colouring later (`syntect`) | helper |
| audio, video | `IMFMediaEngine` or `MediaPlayer`, play on open, space closes | helper (medium), never elevated |
| folder | icon, name, item count and size, counted on a worker with a limit | helper |
| Office and others | shell thumbnail, else large icon with name, kind, size, date | helper |

Later option for Office files: `IPreviewHandler`. It runs out of process in `prevhost.exe`, low integrity by default: [D] https://learn.microsoft.com/en-us/windows/win32/shell/preview-handlers

Direct2D SVG pitfall if it is used anyway: a file with fixed `width`/`height` is drawn at that size, not at the viewport size. The test drew 400x300 into 1600x1200 [M].

**To feel instant:** show `SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY` at once if cached, then replace it with the full decode. This also hides the slow sandboxed HEIC. `GetImage` must not run on the UI thread unless cache-only: [D] https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellitemimagefactory-getimage

### 6.3 Sandbox, proven end to end [M] (`dec.rs`, `sb.rs`)
Parent opens the file read-only and creates a 64 MB section. The child gets **only those two handles** (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`), has no access to the file path, decodes with WIC and writes size + pixels to the section.

| File | plain child | AppContainer child |
|---|---|---|
| PNG 4000x3000 | 152 ms | 202-226 ms |
| JPEG | 132 ms | 87-108 ms |
| HEIC | 425 ms | 1379 ms |
| text file (bad input) | | clean error `0x88982F50` |

Whole time including process start; spawning took 4-7 ms, 43 ms the first time. The child could not open the same files by path ("Access is denied") [M]. A fresh child per file is affordable; one spare child kept waiting would save roughly the start-up cost.

How the AppContainer was made:
- `CreateProcessW` with `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` failed with `0x80070002` when no profile existed [M]. The documented way creates a profile first with `CreateAppContainerProfile`: [D] https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer . Not tried, because it writes to the registry. **For the product, use the documented profile.**
- What worked without a profile: `DeriveAppContainerSidFromAppContainerName` -> `CreateAppContainerToken` (exported by `kernelbase.dll`, not in the installed SDK headers, no docs page found) -> `CreateProcessAsUserW`. Chromium loads the same function the same way [S, `base/win/access_token.cc`]. Good fallback.
- **The exe must be readable by app containers.** `C:\Program Files` grants that by default [M]; the user's `Developer` folder does not [M]. In development, grant `S-1-15-2-1:(RX)` on the build folder.
- Low integrity (restricted token, `S-1-16-4096`) also ran every decoder [M] and is the simplest fallback, but it can still read the user's files and use the network [B].
- Job object: `KILL_ON_JOB_CLOSE | ACTIVE_PROCESS = 1 | JOB_MEMORY 2 GB | DIE_ON_UNHANDLED_EXCEPTION`. All low-integrity and `actok` runs were made under it [M]; `dec.rs` did not use a job. Add a 10 s time limit.
- In the parent, trust nothing: check width x height x 4 against the section size with overflow checks, and copy the header once before validating it.

---

## 7. Suggested build order
1. Helper process, pipe, restart logic.
2. shift+cmd+3 and ctrl variant: DXGI + GDI fallback, PNG, folder, clipboard.
3. Area overlay, then window picking.
4. Quick Look: selection, focus rule, window, images and text.
5. Decoder in the AppContainer, then PDF, SVG, media, folders.

Automated tests that need no user: clipboard in a private window station; PNG round trip; focus rule as a pure function over (classes, flags, timing); selection geometry (Shift, Option, Space-move, mixed DPI, negative coordinates); decoder with broken and huge files.

## 8. Only a live test with the user can settle
- Rename box class in the file list and on the desktop, and that Space types a space there, in the address bar and in search.
- Active tab with two or more tabs.
- Type-to-select timing with a file name containing a space.
- Paste into Paint, Word, Discord and the browsers in use.
- Overlay over an elevated window, a full-screen game and an open menu.
- Launching the helper unelevated from the real scheduled task.
- Whether the second monitor is permanent, and what ctrl+shift+cmd+3 should copy with two monitors.

## 9. Side effects of this research
- While testing `ShellBrowserWindow`, five hidden Explorer windows were created and then closed. Right after creating them an Explorer window was the foreground window; I cannot tell whether that was the user or my call.
- The WGC border test showed a coloured frame on the main monitor for about half a second.
- Screen contents were captured in memory only. Nothing was saved, viewed or sent.
- No registry, settings or clipboard changes. ACLs were changed only on a scratch folder, since deleted.
