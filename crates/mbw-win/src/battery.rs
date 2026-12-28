//! How full the Apple keyboard's battery is. Runs in the agent, with normal rights, never in the engine.
//!
//! Asked in this order: the keyboard itself; Windows; the newest log of Magic Utilities, whose driver hides the keyboard's own answer. A value from
//! the log can be hours old, so it is never shown without its time. When the driver goes, the keyboard answers again and the log is not opened.
use crate::hid::{self, Answer, Exit, Keyboard, LEAVE_MS, Layout, Slot, Watch};
use crate::{devices, launch, log};
use mbw_core::names::LocalTime;
use mbw_core::proto::{Battery, BatterySource, Problem, ToEngine};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Devices::Properties::DEVPROP_TYPE_BYTE;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SSHORTTIME};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
use windows::Win32::System::Time::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Shell::FOLDERID_LocalAppData;
use windows::core::{GUID, HSTRING, PCWSTR};

/// Magic Utilities' driver, as in `devices`.
const MAGIC_DRIVER: &str = "MagicKeyboard";
/// Its program for the keyboard. It warns of a low battery by itself.
const MAGIC_PROGRAM: &str = "MagicKeyboardUtilities.exe";

// ---- The worker ----

/// Reads the level now and then on a thread of its own. Dropping it ends the thread.
pub struct Gauge { tx: Sender<Msg>, _watch: Option<Watch> }
enum Msg { /** Read now. Says whether the log may be used. */ Look(bool), Devices, Stop }
/// For the agent. `tell` gets `ToEngine::Battery` after every reading and `Problem::KeyboardBatteryLow` once per discharge, on the gauge's thread.
/// `remember`: also across restarts, by an empty file in our own folder. False if nobody is really told, as in the example.
pub fn start(remember: bool, tell: impl Fn(ToEngine) + Send + 'static) -> Gauge {
    let (tx, rx) = channel();
    let events = tx.clone();
    let _watch = Watch::collections(move || { let _ = events.send(Msg::Devices); });
    // Without the thread the level is just not known.
    let _ = std::thread::Builder::new().name("battery".into()).spawn(move || {
        let folder = launch::known_folder(&FOLDERID_LocalAppData).filter(|_| remember);
        work(&rx, tell, look, || launch::runs(MAGIC_PROGRAM), folder.map(|d| d.join("MacButWindows").join("keyboard-battery-low")))
    });
    Gauge { tx, _watch }
}
impl Gauge {
    /// For `FromEngine::Battery`. Never blocks.
    pub fn look(&self, log: bool) { let _ = self.tx.send(Msg::Look(log)); }
}
impl Drop for Gauge { fn drop(&mut self) { let _ = self.tx.send(Msg::Stop); } }

/// `magic_runs`: Magic Utilities warns of a low battery by itself. `marker`: exists while the user has been told of one and the keyboard has not been charged since.
fn work(rx: &Receiver<Msg>, tell: impl Fn(ToEngine), look: impl Fn(bool) -> Found, magic_runs: impl Fn() -> bool, marker: Option<PathBuf>) {
    let (mut plan, mut use_log, mut last, mut source) = (Plan { soon: Some(0), ..Default::default() }, false, None, None);
    let mut told = marker.as_ref().is_some_and(|m| m.exists());
    loop {
        match rx.recv_timeout(Duration::from_millis(plan.wait(ticks()))) {
            Ok(Msg::Look(l)) => { use_log = l; plan.look() }
            Ok(Msg::Devices) => plan.devices_changed(ticks()),
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if !plan.due(ticks(), idle_ms()) { continue }
        let found = look(use_log);
        plan.looked(ticks(), &found);
        let fresh = found.battery;
        let shown = keep(&mut last, found);
        if shown.map(|b| b.source) != source { source = shown.map(|b| b.source); log::note("battery level from (0 nobody, 1 keyboard, 2 Windows, 3 Magic Utilities)", source.map_or(0, |s| s as i64 + 1)) }
        tell(ToEngine::Battery(shown));
        let before = told;
        if let Some(percent) = low(&mut told, fresh, &magic_runs) { tell(ToEngine::Problem(Problem::KeyboardBatteryLow(percent))) }
        if told != before && let Some(m) = &marker { let _ = if told { m.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(m, "")) } else { fs::remove_file(m) }; }
    }
}
/// A keyboard that is busy or asleep may miss a question. Its last own answer then stays, and the texts show its time. Everything else is forgotten.
fn keep(last: &mut Option<(GUID, Battery)>, found: Found) -> Option<Battery> {
    match (found.battery, found.keyboard) {
        (Some(b), Some(k)) => *last = (b.source == BatterySource::Keyboard).then_some((k, b)),
        (None, Some(k)) if found.silent && last.is_some_and(|l| l.0 == k) => return last.map(|l| l.1),
        _ => *last = None,
    }
    found.battery
}

/// When to read. Times in ms, as `GetTickCount64` counts them, so that sleep counts too.
#[derive(Default)]
struct Plan {
    /// Read at this time, whether or not anybody uses the PC, and not before.
    soon: Option<u64>,
    /// The first of the notices about devices since the last reading.
    changed: Option<u64>,
    last: u64, every: u64,
    /// Questions without an answer, one after the other.
    missed: u32,
}
/// After a device came or went. The keyboard's parts appear one after the other, and a driver may be changed in the middle of that.
const SETTLE_MS: u64 = 2000;
/// A loose cable must not put it off for ever.
const SETTLE_AT_MOST_MS: u64 = 10_000;
const MINUTE: u64 = 60_000;
impl Plan {
    /// The engine wants to know, because the log may be used from now on or no longer. Mostly the driver has just changed: then what that needs comes first.
    fn look(&mut self) { self.soon.get_or_insert(0); self.missed = 0 }
    fn devices_changed(&mut self, now: u64) {
        let settled = (now + SETTLE_MS).min(*self.changed.get_or_insert(now) + SETTLE_AT_MOST_MS);
        self.soon = Some(self.soon.map_or(settled, |t| t.max(settled)));
        self.missed = 0;
    }
    /// Nobody has touched the PC since the last reading: then the keyboard may be asleep, and a question could wake it. Its level can wait.
    fn due(&self, now: u64, idle: u64) -> bool {
        let since = now.saturating_sub(self.last);
        self.soon.map_or(since >= self.every && idle < since, |t| now >= t)
    }
    /// How long to sleep before asking `due` again.
    fn wait(&self, now: u64) -> u64 {
        if let Some(t) = self.soon { return t.saturating_sub(now) }
        (self.last + self.every).checked_sub(now).filter(|t| *t > 0).unwrap_or(MINUTE)
    }
    /// By cable the level changes within minutes and asking costs the keyboard nothing. By Bluetooth it lasts for weeks, and each question takes a little of
    /// it. A keyboard that says nothing is asked again soon, but less and less often. Windows and the log can be asked at any time.
    fn looked(&mut self, now: u64, found: &Found) {
        let regular = if found.bluetooth && found.asked { 30 * MINUTE } else { 5 * MINUTE };
        self.missed = if found.silent { self.missed + 1 } else { 0 };
        self.every = if found.silent { (MINUTE << (self.missed - 1).min(5)).min(regular) } else { regular };
        (self.soon, self.changed, self.last) = (found.left.then_some(now + LEAVE_MS), None, now);
    }
}
fn ticks() -> u64 { unsafe { GetTickCount64() } }
/// Since the last key or mouse movement.
fn idle_ms() -> u64 {
    let mut l = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, ..Default::default() };
    if unsafe { GetLastInputInfo(&mut l) }.as_bool() { unsafe { GetTickCount() }.wrapping_sub(l.dwTime).into() } else { 0 }
}

/// At most one notice until the keyboard has been charged again.
fn low(told: &mut bool, fresh: Option<Battery>, magic_runs: impl Fn() -> bool) -> Option<u8> {
    // Only what the keyboard itself has just said. Nobody knows how old the others are.
    let b = fresh.filter(|b| b.source == BatterySource::Keyboard)?;
    if b.percent >= CHARGED { *told = false }
    if *told || b.percent > LOW || b.charging == Some(true) || magic_runs() { return None }
    *told = true;
    Some(b.percent)
}
const LOW: u8 = 10;
/// Well above `LOW`, so that a level that swings around it does not warn twice.
const CHARGED: u8 = 20;

// ---- One reading ----

/// Takes a few ms, but a keyboard that does not answer can hold it up for some seconds: never on a window thread.
/// `log`: the integration with Magic Utilities is in effect. Even then its log counts only while its driver sits on the connected keyboard.
pub fn read(log: bool) -> Option<Battery> { look(log).battery }
#[derive(Default)]
struct Found {
    battery: Option<Battery>, keyboard: Option<GUID>, bluetooth: bool,
    /// The keyboard itself has a level, so it was asked.
    asked: bool,
    /// But it did not say it this time.
    silent: bool,
    /// Windows wanted to remove the keyboard or change its driver in the middle of the question.
    left: bool,
}
fn look(log: bool) -> Found {
    let mut first = Found::default();
    for k in hid::keyboards() {
        let from_log = || launch::known_folder(&FOLDERID_LocalAppData).and_then(|d| ask_log(&d, k.product, now()));
        let found = choose(&k, log, || ask_keyboard(&k), || ask_windows(&k.container), from_log);
        if found.battery.is_some() { return found }
        if first.keyboard.is_none() { first = found }
    }
    first
}
/// Each source is asked only if the one before it knew nothing.
fn choose(k: &Keyboard, log: bool, keyboard: impl FnOnce() -> Direct, windows: impl FnOnce() -> Option<u8>, from_log: impl FnOnce() -> Option<(u8, u64)>) -> Found {
    let is = |percent, charging, source, at| Battery { percent, charging, source, at };
    let answer = keyboard();
    if answer == Direct::Left { return Found { keyboard: Some(k.container), bluetooth: k.bluetooth, asked: true, silent: true, left: true, battery: None } }
    let own = if let Direct::Level(percent, charging) = answer { Some(is(percent, charging, BatterySource::Keyboard, now())) } else { None };
    let battery = own.or_else(|| windows().filter(|_| k.bluetooth).map(|p| is(p, None, BatterySource::Windows, now()))).or_else(|| {
        // The log stays behind when Magic Utilities is uninstalled. The driver does not.
        if !log || !k.drivers.iter().any(|d| d.eq_ignore_ascii_case(MAGIC_DRIVER)) { return None }
        from_log().map(|(p, at)| is(p, None, BatterySource::MagicUtilities, at))
    });
    Found { battery, keyboard: Some(k.container), bluetooth: k.bluetooth, asked: answer != Direct::Never, silent: answer == Direct::Silent, left: false }
}
fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// For the example: every source by itself, without anything that names the one keyboard.
#[doc(hidden)]
pub fn sources() -> Vec<String> {
    let mut list = vec![];
    for k in hid::keyboards() {
        list.push(format!("Apple keyboard {:04x} by {}, drivers {:?}", k.product, if k.bluetooth { "Bluetooth" } else { "USB" }, k.drivers));
        for path in &k.collections {
            let Some((_, l)) = hid::open(path, false) else { list.push("  a collection that cannot be opened".into()); continue };
            let levels = declared(&l);
            list.push(format!("  collection {:#06x}:{:#06x}, battery level: {}", l.caps.UsagePage, l.caps.Usage, if levels.is_empty() { "no" } else { "declared" }));
            // Our own way of asking must bring the same as Windows' function, which has no time limit.
            if !levels.is_empty() { list.push(format!("  Windows' own function brings {:?}", level(&l, |kind, number| hid::ask_without_limit(path, kind, number, l.length(kind))))) }
        }
        let t = std::time::Instant::now();
        list.push(format!("  the keyboard says {:?} after {:?}", ask_keyboard(&k), t.elapsed()));
        list.push(format!("  Windows says {:?}", ask_windows(&k.container)));
        let log = launch::known_folder(&FOLDERID_LocalAppData).and_then(|d| ask_log(&d, k.product, now()));
        list.push(format!("  the log says {:?}", log.map(|(p, at)| format!("{p}%, {} minutes ago", now().saturating_sub(at) / 60))));
    }
    list
}

// ---- The keyboard itself ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Direct { /** This collection knows nothing about a battery. */ Never, Silent, Level(u8, Option<bool>), /** Windows wanted the keyboard to be closed. */ Left }
/// Battery System page: AbsoluteStateOfCharge. Generic Device Controls page: Battery Strength, on older keyboards.
const LEVELS: [(u16, u16); 2] = [(0x85, 0x65), (0x06, 0x20)];
const CHARGING: (u16, u16) = (0x85, 0x44);
/// A keyboard on the desk answers within a few ms. By Bluetooth it may have to wake up.
const ANSWER_MS: u32 = 2000;

fn ask_keyboard(k: &Keyboard) -> Direct {
    let mut result = Direct::Never;
    for path in &k.collections {
        let Some((file, layout)) = hid::open(path, true).or_else(|| hid::open(path, false)) else { continue };
        // Only what has a level is kept open: nobody else has to wait for us when its driver is changed.
        if declared(&layout).is_empty() { continue }
        let slot = Slot::new(file, layout.length(HidP_Input).max(layout.length(HidP_Feature)));
        let (Some(slot), Some(exit)) = (slot, Exit::new()) else { continue };
        let found = Arc::new(exit).visit(slot, |slot, exit| level(&layout, |kind, number| {
            let length = layout.length(kind);
            if !slot.ask(kind, number, length) || slot.finish_unless(exit, ANSWER_MS) != Answer::Got { return None }
            Some(slot.report()?[..length].to_vec())
        }));
        match found { None => return Direct::Left, Some(Direct::Never) => {} Some(Direct::Silent) => result = Direct::Silent, Some(level) => return level }
    }
    result
}
/// Where a level can be asked for: the kind of report, its number, and what stands for the level in it.
fn declared(l: &Layout) -> Vec<(HIDP_REPORT_TYPE, u8, (u16, u16))> {
    // A report with keys is never asked for.
    let kinds = [HidP_Input, HidP_Feature].into_iter().filter(|kind| *kind != HidP_Input || !l.carries_keys());
    kinds.flat_map(|kind| LEVELS.into_iter().flat_map(move |is| l.value_reports(kind, is.0, is.1).into_iter().map(move |number| (kind, number, is)))).collect()
}
/// `ask` fetches a report by its number.
fn level(l: &Layout, mut ask: impl FnMut(HIDP_REPORT_TYPE, u8) -> Option<Vec<u8>>) -> Direct {
    let mut result = Direct::Never;
    for (kind, number, (page, usage)) in declared(l) {
        result = Direct::Silent;
        let Some(mut report) = ask(kind, number) else { return result }; // the next question would only take as long again
        // Apple's keyboards say percent whatever range they declare [D, Linux: HID_BATTERY_QUIRK_PERCENT]. 0 comes before the first measurement.
        let Some(v @ 1..=100) = l.value(kind, page, usage, &report) else { continue };
        let charging = (l.button_report(kind, CHARGING.0, CHARGING.1) == Some(number)).then(|| l.pressed(kind, CHARGING.0, &mut report)).flatten().map(|on| on.contains(&CHARGING.1));
        return Direct::Level(v as u8, charging);
    }
    result
}

// ---- Windows ----

/// What the Bluetooth page of Windows' settings shows. Not documented, but the same since Windows 10.
const WINDOWS_LEVEL: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5), pid: 2 };
fn ask_windows(keyboard: &GUID) -> Option<u8> {
    let nodes = ["BTHENUM", "BTHLE", "BTHLEDEVICE"].into_iter().flat_map(present_nodes);
    of_keyboard(nodes.map(|n| (hid::container(n), move || hid::property(n, &WINDOWS_LEVEL, DEVPROP_TYPE_BYTE).map(|[p]: [u8; 1]| p))), keyboard)
}
/// Windows keeps the value at some part of the device, so all parts are searched, but only those of this very device: a phone has the same maker.
fn of_keyboard(nodes: impl Iterator<Item = (Option<GUID>, impl Fn() -> Option<u8>)>, keyboard: &GUID) -> Option<u8> {
    nodes.filter(|n| n.0.as_ref() == Some(keyboard)).find_map(|n| n.1().filter(|p| (1..=100).contains(p)))
}
fn present_nodes(bus: &str) -> Vec<u32> {
    let (bus, mut len, how) = (HSTRING::from(bus), 0, CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT);
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, &bus, how) != CR_SUCCESS { return vec![] }
        let mut list = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(&bus, &mut list, how) != CR_SUCCESS { return vec![] }
        devices::strings(&list).iter().filter_map(|id| hid::node(id)).collect()
    }
}

// ---- The log of Magic Utilities ----

const FOLDER: &str = "MagicUtilities";
const MAX_BYTES: u64 = 256 * 1024;
/// In use this keyboard loses a few percent a day at most, but it may have been charged since.
const LOG_KEEPS_S: u64 = 24 * 3600;
/// A clock may be set back a little.
const AHEAD_S: u64 = 120;

/// Level and time of the last valid line. The file belongs to another program: nothing in it is trusted, and nothing else in it is kept.
fn ask_log(local: &Path, product: u16, now: u64) -> Option<(u8, u64)> {
    // After a restart the newest file may not name the battery yet.
    let (percent, at) = logs(&local.join(FOLDER))?.iter().take(3).find_map(|name| last_line(&tail(local, name)?, product))?;
    (at <= now + AHEAD_S && now < at + LOG_KEEPS_S).then_some((percent, at.min(now)))
}
/// Newest first: the name holds the date.
fn logs(folder: &Path) -> Option<Vec<String>> {
    if fs::symlink_metadata(folder).ok()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { return None }
    let mut names: Vec<String> = fs::read_dir(folder).ok()?.take(10_000).filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| is_log(n)).collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    Some(names)
}
/// `MagicKeyboardUtilities-261227-155107.log`
fn is_log(name: &str) -> bool {
    let Some(stamp) = name.strip_prefix("MagicKeyboardUtilities-").and_then(|n| n.strip_suffix(".log")) else { return false };
    fits(stamp, "000000-000000")
}
/// The last 256 KB. None if a link leads anywhere else.
fn tail(local: &Path, name: &str) -> Option<String> {
    // Shares everything, so that Magic Utilities can go on writing and delete the file. A link is opened itself, not what it points to.
    let mut f = File::options().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(local.join(FOLDER).join(name)).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { return None }
    let wanted = fs::canonicalize(local).ok()?.join(FOLDER).join(name);
    if !final_path(&f)?.as_os_str().eq_ignore_ascii_case(wanted.as_os_str()) { return None }
    // The folder list says 0 bytes while the file is being written. The open file knows better.
    let start = f.seek(SeekFrom::End(0)).ok()?.saturating_sub(MAX_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut text = vec![];
    f.take(MAX_BYTES).read_to_end(&mut text).ok()?;
    let mut text = String::from_utf8_lossy(&text).into_owned();
    if start > 0 { text = text.split_off(text.find('\n')?) } // the first line has lost its beginning
    Some(text)
}
fn final_path(f: &File) -> Option<PathBuf> {
    let mut b = vec![0u16; 32768];
    let n = unsafe { GetFinalPathNameByHandleW(HANDLE(f.as_raw_handle()), &mut b, FILE_NAME_NORMALIZED) } as usize;
    Some(String::from_utf16(b.get(..n).filter(|p| !p.is_empty())?).ok()?.into())
}
fn last_line(text: &str, product: u16) -> Option<(u8, u64)> { text.rsplit('\n').find_map(|l| line(l.trim_end_matches('\r'), product)) }
/// `Debug  [2026-12-27 15:52:23.171] Magic Keyboard with Numeric Keypad [0x05AC/0x026C, USB, Battery=100%[5|0], BthPower=0, ...`
/// The line goes on with the keyboard's address, which is not looked at. "-1%" stands for a level it does not know.
fn line(l: &str, product: u16) -> Option<(u8, u64)> {
    let (kind, l) = l.split_once(" [")?;
    if !fits(kind.trim_end(), &"a".repeat(kind.trim_end().len())) { return None }
    let (time, l) = l.split_once("] ")?;
    if !fits(time, "0000-00-00 00:00:00.000") { return None }
    let (name, l) = l.split_once(" [0x")?;
    if name.len() > 100 || name.contains(['[', ']', '=']) { return None }
    let l = l.strip_prefix("05AC/0x").or_else(|| l.strip_prefix("004C/0x"))?;
    let l = l.strip_prefix(&format!("{product:04X}, "))?;
    let l = l.strip_prefix("USB, Battery=").or_else(|| l.strip_prefix("Bluetooth, Battery="))?;
    let percent = l.split_once("%[")?.0;
    if percent.is_empty() || percent.len() > 3 || !fits(percent, &"0".repeat(percent.len())) { return None }
    let percent = percent.parse().ok().filter(|p| *p <= 100)?;
    Some((percent, from_local(time)?))
}
/// `0` stands for a digit, `a` for a letter, everything else for itself.
fn fits(s: &str, form: &str) -> bool {
    !s.is_empty() && s.len() == form.len() && s.bytes().zip(form.bytes()).all(|(c, f)| match f { b'0' => c.is_ascii_digit(), b'a' => c.is_ascii_alphabetic(), f => c == f })
}
/// The log uses the PC's local time.
fn from_local(t: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<u16>().ok();
    let local = SYSTEMTIME { wYear: n(0..4)?, wMonth: n(5..7)?, wDay: n(8..10)?, wHour: n(11..13)?, wMinute: n(14..16)?, wSecond: n(17..19)?, ..Default::default() };
    let (mut utc, mut ft) = (SYSTEMTIME::default(), FILETIME::default());
    unsafe { TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).and_then(|()| SystemTimeToFileTime(&utc, &mut ft)) }.ok()?;
    ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64).checked_div(10_000_000)?.checked_sub(TO_1970)
}
/// Seconds from 1601, where Windows starts to count.
const TO_1970: u64 = 11_644_473_600;
fn to_local(at: u64) -> LocalTime {
    let ft = at.saturating_add(TO_1970).saturating_mul(10_000_000);
    let ft = FILETIME { dwHighDateTime: (ft >> 32) as u32, dwLowDateTime: ft as u32 };
    let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let _ = unsafe { FileTimeToSystemTime(&ft, &mut utc).and_then(|()| SystemTimeToTzSpecificLocalTime(None, &utc, &mut t)) };
    LocalTime { year: t.wYear, month: t.wMonth as u8, day: t.wDay as u8, hour: t.wHour as u8, minute: t.wMinute as u8, second: t.wSecond as u8 }
}

// ---- What the user sees ----

/// What the texts need to know about the present moment.
#[derive(Clone, Copy)]
pub struct Clock { /** Seconds since 1970. */ pub now: u64, pub h24: bool, pub local: fn(u64) -> LocalTime }
impl Clock {
    pub fn now() -> Clock {
        let mut b = [0u16; 80]; // Windows' limit for this text
        let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SSHORTTIME, Some(&mut b)) };
        let format = String::from_utf16_lossy(&b[..(n - 1).max(0) as usize]);
        // `H` counts to 24, `h` to 12. Text between quotes is shown as it is.
        Clock { now: now(), h24: format.split('\'').step_by(2).any(|s| s.contains('H')), local: to_local }
    }
}
/// After this time a value is shown with its time, whoever it is from: nobody used the PC, or the agent is gone. While charging it changes fast.
const PRESENT_S: u64 = 35 * 60;
const PRESENT_CHARGING_S: u64 = 10 * 60;
/// `86%`, `86%, charging`, `100% at 3:52 PM`, `100% yesterday at 3:52 PM`. None: not known, or too old to mean anything.
fn phrase(b: Option<Battery>, c: &Clock) -> Option<String> {
    let b = b.filter(|b| b.percent <= 100 && b.at <= c.now.saturating_add(AHEAD_S))?;
    let age = c.now.saturating_sub(b.at);
    if age >= LOG_KEEPS_S { return None }
    let charging = b.charging == Some(true);
    if b.source != BatterySource::MagicUtilities && age <= if charging { PRESENT_CHARGING_S } else { PRESENT_S } { return Some(format!("{}%{}", b.percent, if charging { ", charging" } else { "" })) }
    let (then, today) = ((c.local)(b.at), (c.local)(c.now));
    let day = if then.day == today.day { "" } else { " yesterday" };
    let time = if c.h24 { format!("{}:{:02}", then.hour, then.minute) } else { format!("{}:{:02} {}", (then.hour + 11) % 12 + 1, then.minute, if then.hour < 12 { "AM" } else { "PM" }) };
    Some(format!("{}%{day} at {time}", b.percent))
}
/// For the tray icon. Windows takes 127 characters.
pub fn tooltip(on: bool, b: Option<Battery>, c: &Clock) -> String {
    let state = if on { "MacButWindows: on" } else { "MacButWindows: off" };
    phrase(b, c).map_or(state.into(), |p| format!("{state}\nKeyboard battery: {p}"))
}
/// A grey line in the tray menu. None: leave it out.
pub fn menu_line(b: Option<Battery>, c: &Clock) -> Option<String> { phrase(b, c).map(|p| format!("Keyboard battery: {p}")) }
/// Next to "Keyboard battery" in the settings window.
pub fn settings_row(b: Option<Battery>, c: &Clock) -> String {
    match phrase(b, c) {
        Some(p) if b.is_some_and(|b| b.source == BatterySource::MagicUtilities) => format!("{p}, reported by Magic Utilities"),
        Some(p) => p,
        None => "Not known at the moment".into(),
    }
}
/// The tray notification for `Problem::KeyboardBatteryLow`.
pub fn low_text(percent: u8) -> String { format!("The battery of your keyboard is at {percent}%. Connect its cable to charge it.") }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::tests::{Part, battery, made};
    use std::os::windows::process::CommandExt;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::time::Instant;

    const KEYBOARD: GUID = GUID::from_u128(1);
    const PHONE: GUID = GUID::from_u128(2);
    fn keyboard(bluetooth: bool, drivers: &[&str]) -> Keyboard { Keyboard { product: 0x026C, bluetooth, drivers: drivers.iter().map(|d| d.to_string()).collect(), container: KEYBOARD, collections: vec![] } }
    fn own(percent: u8, charging: Option<bool>, at: u64) -> Option<Battery> { Some(Battery { percent, charging, source: BatterySource::Keyboard, at }) }
    fn logged(percent: u8, at: u64) -> Option<Battery> { Some(Battery { percent, charging: None, source: BatterySource::MagicUtilities, at }) }
    fn temp(name: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("mbw-battery-{name}-{}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(d.join(FOLDER)).unwrap(); d }

    // ---- Sources ----

    #[test] fn the_keyboards_own_report() {
        let l = battery();
        let says = |report: Option<&[u8]>| { let mut asked = vec![]; let r = level(&l, |kind, number| { asked.push((kind.0, number)); report.map(<[u8]>::to_vec) }); assert_eq!(asked, [(HidP_Input.0, 0x90)]); r };
        // Both were read from the keyboard on this PC.
        assert_eq!(says(Some(&[0x90, 3, 0x56])), Direct::Level(86, Some(true)));
        assert_eq!(says(Some(&[0x90, 5, 0x64])), Direct::Level(100, Some(false)));
        assert_eq!(says(None), Direct::Silent);
        for wrong in [&[0x90, 0, 0][..], &[0x90, 0, 101], &[0x90, 0, 255], &[0x91, 0, 50], &[0x90, 0]] { assert_eq!(says(Some(wrong)), Direct::Silent, "{wrong:?}") }
    }
    #[test] fn older_keyboards_and_other_collections() {
        let strength = |report, keys| Part { report, page: if keys { 7 } else { 6 }, usages: if keys { (0xE0, 0xE7) } else { (0x20, 0x20) }, at: (1, 0), bits: 8, keys };
        // On older keyboards the level is a feature report next to the keys. The report with the keys is never asked for.
        let l = made(1, 6, &[strength(1, true)], &[strength(0x47, false)]);
        assert_eq!(level(&l, |kind, number| { assert_eq!((kind, number), (HidP_Feature, 0x47)); Some(vec![0x47, 73]) }), Direct::Level(73, None));
        assert_eq!(level(&made(1, 6, &[strength(0x47, false)], &[]), |_, _| panic!("this could be a report with keys")), Direct::Never);
        assert_eq!(level(&crate::hid::tests::media(), |_, _| panic!("nothing to ask for")), Direct::Never);
        // Two reports with a level: the second counts if the first makes no sense, but a keyboard that is silent is not asked twice.
        let two = made(0xFF00, 0x14, &[strength(1, false), strength(2, false)], &[]);
        assert_eq!(level(&two, |_, n| Some(vec![n, if n == 1 { 0 } else { 44 }])), Direct::Level(44, None));
        let mut asked = 0; assert_eq!(level(&two, |_, _| { asked += 1; None }), Direct::Silent); assert_eq!(asked, 1);
    }
    #[test] fn the_phones_level_is_not_the_keyboards() {
        type Node = (Option<GUID>, fn() -> Option<u8>);
        fn never() -> Option<u8> { panic!("asked a device that is not the keyboard") }
        let of = |nodes: &[Node]| of_keyboard(nodes.iter().copied(), &KEYBOARD);
        assert_eq!(of(&[(Some(PHONE), never), (None, never), (Some(KEYBOARD), || None)]), None);
        assert_eq!(of(&[(Some(PHONE), never), (Some(KEYBOARD), || None), (Some(KEYBOARD), || Some(64)), (Some(KEYBOARD), never)]), Some(64));
        assert_eq!(of(&[(Some(KEYBOARD), || Some(0)), (Some(KEYBOARD), || Some(255))]), None); assert_eq!(of(&[]), None);
    }
    #[test] fn order_of_the_sources() {
        let ask = |bluetooth, drivers: &[&str], log, direct, windows: Option<u8>| {
            let read = std::cell::Cell::new(false);
            let f = choose(&keyboard(bluetooth, drivers), log, || direct, || windows, || { read.set(true); Some((50, 1000)) });
            assert_eq!((f.asked, f.left), (direct != Direct::Never, direct == Direct::Left)); (f.battery.map(|b| (b.source, b.percent, b.charging)), f.silent, read.get())
        };
        use BatterySource::*; let magic = &["HidUsb", "magickeyboard"][..]; let plain = &["HidUsb"][..];
        assert_eq!(ask(false, plain, true, Direct::Level(86, Some(true)), Some(9)), (Some((Keyboard, 86, Some(true))), false, false));
        assert_eq!(ask(false, magic, true, Direct::Level(86, None), None), (Some((Keyboard, 86, None)), false, false), "the keyboard's own word counts more than the log");
        assert_eq!(ask(true, magic, true, Direct::Never, Some(9)), (Some((Windows, 9, None)), false, false));
        assert_eq!(ask(false, magic, true, Direct::Never, None), (Some((MagicUtilities, 50, None)), false, true));
        assert_eq!(ask(true, magic, true, Direct::Silent, None), (Some((MagicUtilities, 50, None)), true, true));
        // Off, or uninstalled: the log is not even opened.
        assert_eq!(ask(false, magic, false, Direct::Never, None), (None, false, false)); assert_eq!(ask(false, plain, true, Direct::Never, None), (None, false, false)); assert_eq!(ask(false, &["KeyMagic2"], true, Direct::Silent, None), (None, true, false));
        assert_eq!(ask(false, plain, false, Direct::Never, Some(9)), (None, false, false), "by cable Windows has no level");
        // Its driver is being changed: whatever the others say, it may be wrong in a moment.
        assert_eq!(ask(true, magic, true, Direct::Left, Some(9)), (None, true, false));
    }
    #[test] fn a_missed_answer_does_not_hide_the_level() {
        let found = |battery: Option<Battery>, keyboard, silent| Found { battery, keyboard, bluetooth: true, asked: true, silent, left: false }; let mut last = None;
        assert_eq!(keep(&mut last, found(None, Some(KEYBOARD), true)), None); assert_eq!(keep(&mut last, found(own(80, None, 5), Some(KEYBOARD), false)), own(80, None, 5));
        for _ in 0..3 { assert_eq!(keep(&mut last, found(None, Some(KEYBOARD), true)), own(80, None, 5)) }
        assert_eq!(keep(&mut last, found(None, Some(PHONE), true)), None, "another keyboard"); assert_eq!(keep(&mut last, found(None, Some(KEYBOARD), true)), None);
        keep(&mut last, found(own(80, None, 5), Some(KEYBOARD), false)); assert_eq!(keep(&mut last, found(None, None, false)), None, "it has gone"); assert!(last.is_none());
        keep(&mut last, found(own(80, None, 5), Some(KEYBOARD), false)); assert_eq!(keep(&mut last, found(None, Some(KEYBOARD), false)), None, "a driver hides it now");
        keep(&mut last, found(logged(80, 5), Some(KEYBOARD), false)); assert_eq!(keep(&mut last, found(None, Some(KEYBOARD), true)), None, "a logged value is not kept");
    }

    // ---- Log ----

    const LINE: &str = "Debug  [2026-12-27 15:52:23.171] Magic Keyboard with Numeric Keypad [0x05AC/0x026C, USB, Battery=100%[5|0], BthPower=0, Bth=x, FastBth=y, BthRadioPower=-1]";
    #[test] fn only_lines_of_the_strict_form_count() {
        let at = from_local("2026-12-27 15:52:23.171"); assert!(at.is_some());
        let is = |l: &str| line(l, 0x026C).map(|(p, t)| { assert_eq!(Some(t), at); p });
        assert_eq!(is(LINE), Some(100));
        for (from, to, percent) in [("] Magic", "]  Magic", 100), ("0x05AC/0x026C, USB", "0x004C/0x026C, Bluetooth", 100), ("=100%[5|0]", "=0%[1|0]", 0), ("=100%", "=7%", 7), ("Debug ", "Info", 100), (" with Numeric Keypad", "", 100), ("5|0], BthPower=0, Bth=x, FastBth=y, BthRadioPower=-1]", "", 100)] { assert_eq!(is(&LINE.replace(from, to)), Some(percent), "{to}") }
        for (from, to) in [
            ("=100%[5|0]", "=-1%[15|240]"), ("=100%", "=101%"), ("=100%", "=999%"), ("=100%", "=1000%"), ("=100%", "=+10%"), ("=100%", "= 10%"), ("=100%", "=%"), ("=100%", "=10.5%"), ("=100%", "=0x10%"), ("=100%[", "=100 ["), ("=100%[5|0], BthPower", "=10"),
            ("=100%", "=\u{0661}%"), ("0x05AC", "0x046D"), ("0x026C", "0x026D"), ("0x026C", "0x792D"), ("0x026C", "0x26C"), ("USB", "Wifi"), ("USB, ", ""), ("USB, Battery", "USB, Bth=1, Battery"), ("2026-12-27 15", "2026-13-27 15"), ("2026-12-27 15", "2026-02-30 15"), ("15:52:23.171", "25:52:23.171"), ("15:52:23.171", "15:60:23.171"),
            ("15:52:23.171", "15:52:23"), ("2026-12-27 15:52:23.171", "yesterday"), ("Debug  ", ""), ("Debug", "De bug"), ("Debug", "[x]"), ("Magic Keyboard", "a [b] c"), ("Magic Keyboard", "Battery=5% [0x"), (" [0x05AC", " 0x05AC"),
        ] { let l = LINE.replacen(from, to, 1); assert_ne!(l, LINE); assert_eq!(line(&l, 0x026C), None, "{l}") }
        assert_eq!(line(LINE, 0x0265), None, "another device"); assert_eq!(line(&format!("Debug  [2026-12-27 15:52:23.171] {} [0x05AC/0x026C, USB, Battery=5%[", "x".repeat(101)), 0x026C), None);
        for l in ["", " [", "] ", " [] ", "x [] [0x", " [0000-00-00 00:00:00.000] ", "\u{20AC} [\u{20AC}] \u{20AC} [0x05AC/0x026C, "] { assert_eq!(line(l, 0x026C), None) }
        for n in 0..LINE.len() { let cut = line(&LINE[..n], 0x026C); assert!(cut.is_none() || n >= LINE.find("%[").unwrap() + 2, "cut at {n}") } // a line that is being written
    }
    #[test] fn the_last_valid_line_counts() {
        let of = |lines: &[(&str, &str)], end: &str| last_line(&lines.iter().map(|(time, p)| LINE.replace("15:52", time).replace("=100%", &format!("={p}%"))).collect::<Vec<_>>().join(end), 0x026C).map(|l| l.0);
        assert_eq!(of(&[("15:50", "40"), ("15:51", "41"), ("15:52", "-1")], "\r\n"), Some(41)); assert_eq!(of(&[("15:50", "40"), ("15:51", "41")], "\nDebug  [2026-12-27 15:50:00.000] something else\n\n"), Some(41));
        assert_eq!(of(&[("15:50", "-1")], "\n"), None); assert_eq!(last_line("", 0x026C), None);
    }
    /// Whatever stands in the file, the answer is a level or nothing, and never a crash.
    #[test] fn damaged_lines_do_no_harm() {
        let mut n = 7u32; let mut random = |below: usize| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n >> 8) as usize % below }; let mut valid = 0;
        for _ in 0..20_000 {
            let mut b = LINE.as_bytes().to_vec();
            for _ in 0..1 + random(3) { let i = random(b.len()); match random(3) { 0 => b[i] = random(256) as u8, 1 => { b.remove(i); } _ => b.insert(i, b"[]%=0x \xE2"[random(8)]) } }
            if let Some((p, _)) = line(&String::from_utf8_lossy(&b), 0x026C) { assert!(p <= 100); valid += 1 }
        }
        assert!(valid > 100, "most damage is behind the level: {valid}");
    }
    #[test] fn names_of_logs() {
        assert!(is_log("MagicKeyboardUtilities-261227-155107.log"));
        for no in ["MagicMouseUtilities-261227-155107.log", "MagicKeyboardUtilities-261227-155107.log.bak", "MagicKeyboardUtilities-261227-15510.log", "MagicKeyboardUtilities-26122a-155107.log", "MagicKeyboardUtilities-261227155107-.log", "MagicKeyboardUtilities-.log", "MagicKeyboardUtilities.log", ".log", ""] { assert!(!is_log(no), "{no}") }
    }
    #[test] fn the_newest_file_and_its_end() {
        let d = temp("newest"); let file = |n: &str| d.join(FOLDER).join(format!("MagicKeyboardUtilities-{n}.log")); let with = |time: &str, p: u8| format!("{}\r\n", LINE.replace("15:52", time).replace("=100%", &format!("={p}%")));
        let t = from_local("2026-12-27 15:52:23").unwrap(); let ask = |now| ask_log(&d, 0x026C, now);
        assert_eq!(ask(t), None); fs::write(file("261227-100000"), with("15:52", 30)).unwrap(); fs::write(file("261226-235959"), with("15:52", 20)).unwrap(); assert_eq!(ask(t), Some((30, t)));
        fs::write(d.join(FOLDER).join("MagicMouseUtilities-261228-000000.log"), with("15:52", 1)).unwrap(); fs::create_dir(file("261229-000000")).unwrap(); assert_eq!(ask(t), Some((30, t)));
        fs::remove_dir(file("261229-000000")).unwrap();
        // While Magic Utilities writes: the file is open for writing, and the newest one has no level yet.
        use std::io::Write; let mut open = File::options().create_new(true).append(true).open(file("261227-155107")).unwrap(); open.write_all(b"Debug  [2026-12-27 15:51:07.000] Start\r\n").unwrap();
        assert_eq!(ask(t), Some((30, t))); open.write_all(with("15:52", 31).as_bytes()).unwrap(); assert_eq!(ask(t), Some((31, t)));
        // Only the last 256 KB are read, and the level must be in them.
        open.write_all("x\r\n".repeat(80_000).as_bytes()).unwrap(); assert_eq!(ask(t), Some((31, t))); open.write_all("x\r\n".repeat(10_000).as_bytes()).unwrap(); assert_eq!(ask(t), Some((30, t)));
        open.write_all(with("15:52", 32).as_bytes()).unwrap(); open.write_all(&[0xFF; 1000]).unwrap(); assert_eq!(ask(t), Some((32, t)));
        assert_eq!(tail(&d, "MagicKeyboardUtilities-261227-155107.log").unwrap().len() as u64 / 1000, MAX_BYTES / 1000 + 2, "bytes that are no text take three");
        // Too old, or from a time that has not come yet.
        assert_eq!(ask(t + LOG_KEEPS_S - 1), Some((32, t))); assert_eq!(ask(t + LOG_KEEPS_S), None); assert_eq!(ask(t - 60), Some((32, t - 60))); assert_eq!(ask(t - 3600), None);
        drop(open); fs::remove_dir_all(d).unwrap();
    }
    #[test] fn links_are_not_followed() {
        let (d, other) = (temp("links"), temp("elsewhere")); let name = "MagicKeyboardUtilities-261227-155107.log"; let t = from_local("2026-12-27 15:52:23").unwrap();
        fs::write(other.join(FOLDER).join(name), format!("{LINE}\n")).unwrap(); assert_eq!(ask_log(&other, 0x026C, t), Some((100, t)));
        let link = |from: &Path, to: &Path| assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(from).arg(to).creation_flags(0x0800_0000).output().unwrap().status.success());
        // The whole folder is a link; then a link has the name of a log; then a link in front of the folder, which is Windows' own business.
        fs::remove_dir(d.join(FOLDER)).unwrap(); link(&d.join(FOLDER), &other.join(FOLDER)); assert!(logs(&d.join(FOLDER)).is_none()); assert_eq!(tail(&d, name), None); assert_eq!(ask_log(&d, 0x026C, t), None);
        fs::remove_dir(d.join(FOLDER)).unwrap(); fs::create_dir(d.join(FOLDER)).unwrap(); link(&d.join(FOLDER).join(name), &other.join(FOLDER)); assert_eq!(tail(&d, name), None); assert_eq!(ask_log(&d, 0x026C, t), None);
        if std::os::windows::fs::symlink_file(other.join(FOLDER).join(name), d.join(FOLDER).join("MagicKeyboardUtilities-261227-155108.log")).is_ok() { println!("with a file link too"); assert_eq!(ask_log(&d, 0x026C, t), None) }
        let moved = d.join("moved"); link(&moved, &other); assert_eq!(ask_log(&moved, 0x026C, t), Some((100, t)));
        for l in [d.join(FOLDER).join(name), moved] { fs::remove_dir(l).unwrap() } fs::remove_dir_all(d).unwrap(); fs::remove_dir_all(other).unwrap();
    }
    #[test] fn local_time_and_back() {
        for t in ["2026-12-27 15:52:23.171", "2026-07-01 00:00:00.000", "2024-02-29 23:59:59.999"] {
            let l = to_local(from_local(t).unwrap()); assert_eq!(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute, l.second), t[..19]);
        }
        for no in ["", "1500-01-01 00:00:00", "0000-00-00 00:00:00", "2026-1"] { assert_eq!(from_local(no), None, "{no}") } to_local(0); to_local(u64::MAX);
    }

    // ---- When ----

    fn found(bluetooth: bool, direct: Direct) -> Found { Found { bluetooth, asked: direct != Direct::Never, silent: matches!(direct, Direct::Silent | Direct::Left), left: direct == Direct::Left, ..Default::default() } }
    const SAID: Direct = Direct::Level(50, None);
    #[test] fn when_to_read() {
        let mut p = Plan { soon: Some(0), ..Default::default() }; let t = 1_000_000; assert!(p.due(t, 9_999_999)); assert_eq!(p.wait(t), 0);
        // Without a level of its own the keyboard was not asked. What Windows and the log say costs it nothing, by Bluetooth neither.
        for (bluetooth, direct, minutes) in [(false, SAID, 5), (true, SAID, 30), (false, Direct::Never, 5), (true, Direct::Never, 5), (true, Direct::Silent, 1), (false, Direct::Silent, 1)] {
            p = Plan::default(); p.looked(t, &found(bluetooth, direct)); let end = t + minutes * MINUTE;
            assert!(!p.due(end - 1, 0), "{bluetooth} {direct:?}"); assert!(p.due(end, 0)); assert_eq!((p.wait(t), p.wait(end - 5)), (minutes * MINUTE, 5));
            // Nobody has used the PC since: the keyboard is left alone, for a whole night if need be. Then the first movement counts within a minute.
            for later in [end, end + 8 * 60 * MINUTE] { assert!(!p.due(later, later - t)); assert_eq!(p.wait(later), MINUTE); assert!(p.due(later, later - t - 1)) }
        }
        p.due(0, 0); p.wait(0); assert!(idle_ms() < u32::MAX.into());
    }
    /// Somebody uses the PC all day. Gives the minutes at which the keyboard is asked.
    fn day(p: &mut Plan, bluetooth: bool, says: impl Fn(usize) -> Direct) -> Vec<u64> {
        let (mut now, mut asked) = (0, vec![]);
        while now < 8 * 60 * MINUTE { if p.due(now, 0) { p.looked(now, &found(bluetooth, says(asked.len()))); asked.push(now / MINUTE) } now += p.wait(now).max(1) }
        asked
    }
    #[test] fn a_silent_keyboard_is_left_alone() {
        let start = || Plan { soon: Some(0), ..Default::default() };
        let asked = day(&mut start(), true, |_| Direct::Silent); assert_eq!(asked[..8], [0, 1, 3, 7, 15, 31, 61, 91]); assert_eq!(asked.len(), 20);
        assert_eq!(day(&mut start(), true, |_| SAID).len(), 16); let usb = day(&mut start(), false, |_| Direct::Silent); assert_eq!(usb[..6], [0, 1, 3, 7, 12, 17]);
        // An answer starts it all over, and so do a device that comes and a word of the engine.
        assert_eq!(day(&mut start(), true, |n| if n == 3 { SAID } else { Direct::Silent })[..8], [0, 1, 3, 7, 37, 38, 40, 44]);
        for again in [Plan::look, |p: &mut Plan| p.devices_changed(0)] { let mut p = start(); for _ in 0..100 { p.looked(0, &found(true, Direct::Silent)) } assert_eq!(p.wait(0), 30 * MINUTE); again(&mut p); p.looked(0, &found(true, Direct::Silent)); assert_eq!(p.wait(0), MINUTE); }
    }
    /// The installer of a driver takes the keyboard's parts away and brings them back. Nobody may have it open meanwhile.
    #[test] fn a_change_of_devices_has_to_settle() {
        let mut p = Plan::default(); let t = 1_000_000; p.looked(t, &found(true, SAID)); p.devices_changed(t + 100); assert_eq!(p.wait(t + 100), SETTLE_MS); p.devices_changed(t + 1500);
        p.look(); assert_eq!(p.wait(t + 1500), SETTLE_MS, "the engine has seen the same change"); assert!(!p.due(t + 3499, 0) && p.due(t + 3500, 9_999_999)); p.looked(t + 3500, &found(true, SAID)); assert!(!p.due(t + 9000, 0));
        // A loose cable, once a second: not put off for ever, and each time anew.
        for start in [t + 10_000, t + 60_000] { let now = (0..30).map(|n| start + n * 1000).find(|now| { p.devices_changed(*now); p.due(*now, 0) }).unwrap(); assert_eq!(now, start + SETTLE_AT_MOST_MS); p.looked(now, &found(true, SAID)); }
        // It was changed in the middle of a question. What follows does not bring us back any sooner, and nothing regular does.
        p.looked(t, &found(false, Direct::Left)); for early in [t + 100, t + 2000] { p.devices_changed(early); p.look(); } assert!(!p.due(t + LEAVE_MS - 1, 0) && p.due(t + LEAVE_MS, 9_999_999)); p.devices_changed(t + 4000); assert!(!p.due(t + 5999, 0) && p.due(t + 6000, 0));
        p.every = 1; assert!(!p.due(t + 5999, 0));
    }
    #[test] fn one_notice_per_discharge() {
        let mut told = false; let mut is = |b, magic| low(&mut told, b, || magic);
        assert_eq!([12, 11].map(|p| is(own(p, None, 0), false)), [None; 2]); assert_eq!(is(own(10, None, 0), false), Some(10));
        for p in [10, 9, 12, 19, 10, 5, 1] { assert_eq!(is(own(p, Some(false), 0), false), None, "{p}") }
        assert_eq!(is(own(20, Some(true), 0), false), None); assert_eq!(is(own(8, Some(true), 0), false), None, "it is being charged"); assert_eq!(is(own(8, Some(false), 0), false), Some(8));
        assert_eq!(is(own(50, None, 0), false), None);
        for not_fresh in [logged(5, 0), None, Some(Battery { source: BatterySource::Windows, ..own(5, None, 0).unwrap() })] { assert_eq!(is(not_fresh, false), None) }
        assert_eq!(is(own(9, None, 0), true), None, "Magic Utilities has said it"); assert_eq!(is(own(7, None, 0), false), Some(7), "it was ended or uninstalled since");
    }
    /// With Magic Utilities, which warns by itself, and without.
    #[test] fn the_worker() {
        for magic in [false, true] {
            let d = temp(if magic { "worker-with" } else { "worker" }); let marker = d.join("new").join("low"); let (tx, rx) = channel(); let (told, hear) = channel();
            let level: &'static Mutex<Option<Battery>> = Box::leak(Box::new(Mutex::new(own(9, None, now())))); let log: &'static AtomicBool = Box::leak(Box::default());
            let look = move |l: bool| { log.store(l, SeqCst); Found { battery: *level.lock().unwrap(), keyboard: Some(KEYBOARD), ..Default::default() } };
            let start = |rx: Receiver<Msg>| { let (told, marker) = (told.clone(), marker.clone()); std::thread::spawn(move || work(&rx, move |m| told.send(m).unwrap(), look, move || magic, Some(marker))) };
            let get = || hear.recv_timeout(Duration::from_secs(10)).unwrap(); let quiet = || hear.recv_timeout(Duration::from_millis(100)).is_err();
            let t = start(rx); assert_eq!(get(), ToEngine::Battery(own(9, None, level.lock().unwrap().unwrap().at))); assert!(!log.load(SeqCst), "not before the engine says so");
            if !magic { assert_eq!(get(), ToEngine::Problem(Problem::KeyboardBatteryLow(9))) } assert!(quiet()); assert_eq!(marker.exists(), !magic);
            tx.send(Msg::Look(true)).unwrap(); assert!(matches!(get(), ToEngine::Battery(Some(_)))); assert!(log.load(SeqCst)); assert!(quiet(), "told once");
            tx.send(Msg::Stop).unwrap(); t.join().unwrap(); assert_eq!(marker.exists(), !magic);
            // A restart remembers that the user knows, until the keyboard has been charged.
            if magic { fs::create_dir_all(marker.parent().unwrap()).unwrap(); fs::write(&marker, "").unwrap() }
            let (tx, rx) = channel(); let t = start(rx); assert!(matches!(get(), ToEngine::Battery(Some(_)))); assert!(quiet() && marker.exists());
            *level.lock().unwrap() = own(60, None, now()); tx.send(Msg::Look(false)).unwrap(); assert!(matches!(get(), ToEngine::Battery(Some(b)) if b.percent == 60)); assert!(quiet() && !marker.exists() && !log.load(SeqCst));
            *level.lock().unwrap() = None; let asked = Instant::now(); tx.send(Msg::Devices).unwrap(); assert_eq!(get(), ToEngine::Battery(None)); assert!(asked.elapsed() >= Duration::from_millis(SETTLE_MS - 50));
            drop(tx); t.join().unwrap(); fs::remove_dir_all(d).unwrap();
        }
    }

    // ---- Texts ----

    #[test] fn texts() {
        // In this pretend time zone the clock shows the seconds since 1970 as they are. Day 100, 15:52.
        fn local(at: u64) -> LocalTime { LocalTime { year: 2026, month: 1, day: (at / 86400 % 28) as u8, hour: (at / 3600 % 24) as u8, minute: (at / 60 % 60) as u8, second: 0 } }
        const T: u64 = 100 * 86400 + 15 * 3600 + 52 * 60; let clock = |now| Clock { now, h24: false, local }; let say = |b, now| phrase(b, &clock(now));
        // From the log: always with its time, even if it is a second old.
        assert_eq!(say(logged(100, T), T + 1).unwrap(), "100% at 3:52 PM"); assert_eq!(say(logged(100, T), T + 7 * 3600).unwrap(), "100% at 3:52 PM"); assert_eq!(say(logged(100, T), T + 9 * 3600).unwrap(), "100% yesterday at 3:52 PM");
        assert_eq!(phrase(logged(7, T - 15 * 3600), &Clock { h24: true, ..clock(T) }).unwrap(), "7% at 0:52"); assert_eq!(say(logged(7, T - 15 * 3600), T).unwrap(), "7% at 12:52 AM"); assert_eq!(say(logged(7, T - 3 * 3600), T).unwrap(), "7% at 12:52 PM");
        // From the keyboard: with its time as soon as it may have changed.
        assert_eq!(say(own(86, Some(false), T), T + 60).unwrap(), "86%"); assert_eq!(say(own(86, None, T), T + PRESENT_S).unwrap(), "86%"); assert_eq!(say(own(86, None, T), T + PRESENT_S + 1).unwrap(), "86% at 3:52 PM");
        assert_eq!(say(own(86, Some(true), T), T + 60).unwrap(), "86%, charging"); assert_eq!(say(own(86, Some(true), T), T + PRESENT_CHARGING_S + 1).unwrap(), "86% at 3:52 PM");
        // Nothing at all after a day, from the future, or without sense.
        for b in [logged(50, T), own(50, None, T), own(50, Some(true), T)] { assert!(say(b, T + LOG_KEEPS_S - 1).is_some()); assert_eq!(say(b, T + LOG_KEEPS_S), None); assert_eq!(say(b, T - AHEAD_S - 1), None); assert!(say(b, T - AHEAD_S).is_some()) }
        assert_eq!(say(own(101, None, T), T), None); assert_eq!(say(own(1, None, u64::MAX), T), None); assert_eq!(say(own(1, None, 0), u64::MAX), None); assert_eq!(say(None, T), None);
        let c = clock(T);
        assert_eq!(tooltip(true, own(86, None, T), &c), "MacButWindows: on\nKeyboard battery: 86%"); assert_eq!(tooltip(false, None, &c), "MacButWindows: off"); assert!(tooltip(false, logged(100, T - 23 * 3600), &c).encode_utf16().count() < 128);
        assert_eq!(menu_line(logged(100, T), &c).unwrap(), "Keyboard battery: 100% at 3:52 PM"); assert_eq!(menu_line(None, &c), None);
        assert_eq!(settings_row(logged(100, T), &c), "100% at 3:52 PM, reported by Magic Utilities"); assert_eq!(settings_row(own(86, Some(true), T), &c), "86%, charging"); assert_eq!(settings_row(logged(100, T), &clock(T + LOG_KEEPS_S)), "Not known at the moment");
        assert_eq!(low_text(9), "The battery of your keyboard is at 9%. Connect its cable to charge it.");
    }

    /// Reads this PC. Says nothing that identifies the keyboard.
    #[test] fn this_pc() {
        for l in sources() { println!("{l}") }
        // Our own way of asking brings what Windows' function brings, if the keyboard has a level to give.
        for k in hid::keyboards() { if let ours @ Direct::Level(..) = ask_keyboard(&k) {
            let levels = k.collections.iter().filter_map(|c| { let l = hid::open(c, false)?.1; Some(level(&l, |kind, number| hid::ask_without_limit(c, kind, number, l.length(kind)))) }); assert!({ levels }.any(|l| l == ours));
        } }
        let (with, without) = (read(true), read(false)); assert!(without.is_none_or(|b| b.source != BatterySource::MagicUtilities));
        if let Some(b) = with { assert!(b.percent <= 100 && b.at <= now() && now() - b.at < LOG_KEEPS_S); println!("{}", settings_row(with, &Clock::now())) }
        // The real thread, asked and ended.
        let (tx, rx) = channel(); let g = start(false, move |m| { let _ = tx.send(m); }); g.look(true); assert!(matches!(rx.recv_timeout(Duration::from_secs(20)), Ok(ToEngine::Battery(_)))); drop(g);
        while rx.recv_timeout(Duration::from_secs(20)).is_ok() {} assert_eq!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected), "the thread has ended");
    }
}
