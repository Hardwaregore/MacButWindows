//! What the connected Apple keyboard offers to programs besides its keys: battery, media keys. Used by `battery` and `consumer`.
//! Nothing here may log (`tests/no_key_log.rs`). A collection that carries typed keys is never read from.
use crate::launch::{own, raw};
use crate::{devices, wide};
use std::ffi::c_void;
use std::mem::offset_of;
use std::os::windows::io::OwnedHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Devices::Properties::{DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID, DEVPROPTYPE};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::core::{GUID, PCWSTR, Result};

/// Apple's mice and trackpads. A driver may give them a keyboard interface for gestures, but their battery is not the keyboard's.
const POINTING: [u16; 6] = [0x030D, 0x030E, 0x0265, 0x0269, 0x0323, 0x0324];
/// How long a cancelled request may take to end.
const CANCEL_MS: u32 = 1000;
/// When Windows wants a device to be closed, it waits for our answer before it goes on.
pub(crate) const CLOSE_MS: u32 = 2000;
/// Then stay away from the device for this long.
pub(crate) const LEAVE_MS: u64 = 5000;

pub(crate) struct Keyboard {
    pub product: u16,
    pub bluetooth: bool,
    /// The drivers that see its raw reports.
    pub drivers: Vec<String>,
    /// Windows' number for the whole device: the same for all its parts, another one by USB than by Bluetooth. Never show or store it: it belongs to
    /// this one keyboard.
    pub container: GUID,
    /// The paths of all its HID collections, the one with the keys included.
    pub collections: Vec<String>,
}
/// The Apple keyboards that are connected right now.
pub(crate) fn keyboards() -> Vec<Keyboard> {
    let list = |class| devices::present(class).unwrap_or_default();
    find(&list(&GUID_DEVINTERFACE_KEYBOARD), &list(&GUID_DEVINTERFACE_HID), |path| container(node(&devices::instance_id(path)?)?), devices::drivers_of)
}
/// Starts from the keyboard interfaces. Apple's number alone is not enough: an iPhone has the same one, and Windows knows a battery level for it.
fn find(keyboards: &[String], collections: &[String], container: impl Fn(&str) -> Option<GUID>, drivers: impl Fn(&str) -> Vec<String>) -> Vec<Keyboard> {
    let mut found: Vec<Keyboard> = vec![];
    for path in keyboards {
        let (Some(product), Some(id)) = (keyboard(path), container(path)) else { continue };
        if found.iter().any(|k| k.container == id) { continue }
        let collections = collections.iter().filter(|c| self::product(c) == Some(product) && container(c) == Some(id)).cloned().collect();
        found.push(Keyboard { product, bluetooth: path.to_lowercase().contains("vid&"), drivers: drivers(path), container: id, collections });
    }
    found
}
/// The product number of an Apple keyboard. None: a mouse or trackpad, or made by somebody else.
fn keyboard(path: &str) -> Option<u16> { product(path).filter(|p| !POINTING.contains(p)) }
/// The product number of an Apple device. None: made by somebody else.
fn product(path: &str) -> Option<u16> {
    let path = path.to_lowercase();
    if !devices::APPLE.iter().any(|id| path.contains(id)) { return None }
    let at = path.find("pid_").or_else(|| path.find("pid&"))? + 4;
    u16::from_str_radix(path.get(at..at + 4)?, 16).ok()
}

/// Windows' handle for a device, valid at least for the next moment.
pub(crate) fn node(instance: &str) -> Option<u32> {
    let (id, mut node) = (wide(instance), 0);
    (unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(node)
}
pub(crate) fn container(node: u32) -> Option<GUID> {
    let b: [u8; 16] = property(node, &DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID)?;
    let id = GUID { data1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), data2: u16::from_le_bytes([b[4], b[5]]), data3: u16::from_le_bytes([b[6], b[7]]), data4: std::array::from_fn(|i| b[8 + i]) };
    (id != GUID::zeroed()).then_some(id)
}
pub(crate) fn property<const N: usize>(node: u32, key: &DEVPROPKEY, kind: DEVPROPTYPE) -> Option<[u8; N]> {
    let (mut data, mut size, mut found) = ([0; N], N as u32, DEVPROPTYPE::default());
    let r = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut found, Some(data.as_mut_ptr()), &mut size, 0) };
    (r == CR_SUCCESS && found == kind && size as usize == N).then_some(data)
}

/// Opens a collection next to everyone else who uses it. `reading` false asks for no right at all, which Windows grants even for the keys; reports can
/// then not be read, only asked for by number.
pub(crate) fn open(path: &str, reading: bool) -> Option<(OwnedHandle, Layout)> {
    let (path, access) = (wide(path), if reading { GENERIC_READ.0 } else { 0 });
    let file = own(unsafe { CreateFileW(PCWSTR(path.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.ok()?);
    let layout = Layout::of(&file)?;
    Some((file, layout))
}

/// How the reports of a collection are built. Everything is looked up through Windows, so nothing depends on fixed positions.
pub(crate) struct Layout { data: PHIDP_PREPARSED_DATA, pub caps: HIDP_CAPS, #[cfg(test)] made: Vec<u64> }
impl Layout {
    fn of(file: &OwnedHandle) -> Option<Layout> {
        let mut data = PHIDP_PREPARSED_DATA::default();
        if !unsafe { HidD_GetPreparsedData(raw(file), &mut data) } { return None }
        let mut l = Layout { data, caps: HIDP_CAPS::default(), #[cfg(test)] made: vec![] };
        l.look().then_some(l)
    }
    fn look(&mut self) -> bool { unsafe { HidP_GetCaps(self.data, &mut self.caps) == HIDP_STATUS_SUCCESS } }
    /// Keyboard and keypad, and everything else on the page of plain keys.
    pub fn carries_keys(&self) -> bool { self.caps.UsagePage == 0x07 || self.caps.UsagePage == 0x01 && matches!(self.caps.Usage, 0x06 | 0x07) }
    /// Length of a report, its number included.
    pub fn length(&self, kind: HIDP_REPORT_TYPE) -> usize { if kind == HidP_Feature { self.caps.FeatureReportByteLength } else { self.caps.InputReportByteLength }.into() }
    /// The numbers of the reports that hold this value.
    pub fn value_reports(&self, kind: HIDP_REPORT_TYPE, page: u16, usage: u16) -> Vec<u8> {
        let (mut caps, mut n) = ([HIDP_VALUE_CAPS::default(); 16], 16);
        let r = unsafe { HidP_GetSpecificValueCaps(kind, Some(page), None, Some(usage), caps.as_mut_ptr(), &mut n, self.data) };
        if r == HIDP_STATUS_SUCCESS { caps.iter().take(n.into()).map(|c| c.ReportID).collect() } else { vec![] }
    }
    /// The number of the report that holds this key or switch.
    pub fn button_report(&self, kind: HIDP_REPORT_TYPE, page: u16, usage: u16) -> Option<u8> {
        let (mut caps, mut n) = ([HIDP_BUTTON_CAPS::default(); 16], 16);
        let r = unsafe { HidP_GetSpecificButtonCaps(kind, Some(page), None, Some(usage), caps.as_mut_ptr(), &mut n, self.data) };
        (r == HIDP_STATUS_SUCCESS && n > 0).then(|| caps[0].ReportID)
    }
    pub fn value(&self, kind: HIDP_REPORT_TYPE, page: u16, usage: u16, report: &[u8]) -> Option<u32> {
        let mut v = 0;
        (unsafe { HidP_GetUsageValue(kind, page, None, usage, &mut v, self.data, report) } == HIDP_STATUS_SUCCESS).then_some(v)
    }
    /// What is pressed or switched on. None: this report says nothing about this page.
    pub fn pressed(&self, kind: HIDP_REPORT_TYPE, page: u16, report: &mut [u8]) -> Option<Vec<u16>> {
        let mut n = unsafe { HidP_MaxUsageListLength(kind, Some(page), self.data) };
        let mut list = vec![0; n as usize];
        if unsafe { HidP_GetUsages(kind, page, None, list.as_mut_ptr(), &mut n, self.data, report) } != HIDP_STATUS_SUCCESS { return None }
        list.truncate(n as usize);
        Some(list)
    }
}
impl Drop for Layout {
    fn drop(&mut self) {
        #[cfg(test)] if !self.made.is_empty() { return }
        unsafe { HidD_FreePreparsedData(self.data) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Answer { Waiting, Got, /** The device is gone, or refused. */ Gone }
/// One request at a time to a device, without ever waiting longer than wanted. Windows writes into `io` until the request has ended.
pub(crate) struct Slot { file: OwnedHandle, event: OwnedHandle, io: *mut Io, busy: bool }
struct Io { over: OVERLAPPED, buffer: Vec<u8> }
impl Slot {
    /// `size`: length of the longest report.
    pub fn new(file: OwnedHandle, size: usize) -> Option<Slot> {
        let event = own(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?);
        let over = OVERLAPPED { hEvent: raw(&event), ..Default::default() };
        Some(Slot { io: Box::into_raw(Box::new(Io { over, buffer: vec![0; size.max(1)] })), file, event, busy: false })
    }
    pub fn file(&self) -> HANDLE { raw(&self.file) }
    /// Set when the request has ended.
    pub fn event(&self) -> HANDLE { raw(&self.event) }
    /// Waits for the next report the device sends by itself. False: the device is gone.
    pub fn read(&mut self) -> bool { self.begin(0, |file, to, over| unsafe { ReadFile(file, Some(to), None, Some(over)) }) }
    /// Fetches report `number` from the device. `length`: as `Layout::length` says for `kind`.
    pub fn ask(&mut self, kind: HIDP_REPORT_TYPE, number: u8, length: usize) -> bool {
        self.begin(number, |file, to, over| {
            let (p, n) = (to.as_mut_ptr().cast::<c_void>(), to.len().min(length) as u32);
            unsafe { DeviceIoControl(file, question(kind), Some(p), n, Some(p), n, None, Some(over)) }
        })
    }
    fn begin(&mut self, first: u8, f: impl FnOnce(HANDLE, &mut [u8], *mut OVERLAPPED) -> Result<()>) -> bool {
        if self.busy { return false }
        let r = unsafe {
            let buffer = &mut (*self.io).buffer;
            buffer.fill(0);
            buffer[0] = first;
            f(raw(&self.file), buffer, &raw mut (*self.io).over)
        };
        self.busy = match r { Ok(()) => true, Err(e) => e.code() == ERROR_IO_PENDING.to_hresult() };
        self.busy
    }
    /// Waits `ms` at most.
    pub fn finish(&mut self, ms: u32) -> Answer {
        if !self.busy { return Answer::Gone }
        let mut n = 0;
        let a = answer(unsafe { GetOverlappedResultEx(raw(&self.file), &raw const (*self.io).over, &mut n, ms, false) });
        self.busy = a == Answer::Waiting;
        a
    }
    /// The same, but ends at once when Windows wants the device to be closed.
    pub fn finish_unless(&mut self, exit: &Exit, ms: u32) -> Answer {
        unsafe { WaitForMultipleObjects(&[raw(&exit.wanted), self.event()], false, ms) };
        self.finish(0)
    }
    /// The report that has arrived. None while Windows may still write to it.
    pub fn report(&mut self) -> Option<&mut [u8]> { if self.busy { None } else { Some(unsafe { &mut (*self.io).buffer }) } }
}
/// The code for "fetch a report", as in Microsoft's hidclass.h: CTL_CODE(FILE_DEVICE_KEYBOARD, n, METHOD_OUT_DIRECT, FILE_ANY_ACCESS). `HidD_GetInputReport`
/// and `HidD_GetFeature` send the same, but wait for as long as the device likes.
const fn question(kind: HIDP_REPORT_TYPE) -> u32 { 0xB << 16 | if kind.0 == HidP_Feature.0 { 100 } else { 104 } << 2 | 2 }
/// Asks with Windows' own function, to compare. For the example and the tests, because the app must not wait for as long as a device likes. This gives up
/// after 5 s, but the thread stays until the device answers.
pub(crate) fn ask_without_limit(path: &str, kind: HIDP_REPORT_TYPE, number: u8, length: usize) -> Option<Vec<u8>> {
    let (path, (tx, rx)) = (path.to_string(), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        let Some((file, _)) = open(&path, true).or_else(|| open(&path, false)) else { return };
        let mut report = vec![0; length];
        report[0] = number;
        let (p, n) = (report.as_mut_ptr().cast(), length as u32);
        if unsafe { if kind == HidP_Feature { HidD_GetFeature(raw(&file), p, n) } else { HidD_GetInputReport(raw(&file), p, n) } } { let _ = tx.send(report); }
    });
    rx.recv_timeout(std::time::Duration::from_secs(5)).ok()
}
/// Only the result counts. A second look at the request could find it finished in the meantime, and a report that has arrived would be lost.
fn answer(r: Result<()>) -> Answer {
    match r {
        Ok(()) => Answer::Got,
        Err(e) if [ERROR_IO_INCOMPLETE, WIN32_ERROR(WAIT_TIMEOUT.0)].iter().any(|w| w.to_hresult() == e.code()) => Answer::Waiting,
        Err(_) => Answer::Gone,
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        if self.busy {
            let _ = unsafe { CancelIoEx(raw(&self.file), Some(&raw const (*self.io).over)) };
            // A driver that does not let go: these few bytes stay reserved for it. Freeing them could damage our memory, waiting could take for ever.
            if self.finish(CANCEL_MS) == Answer::Waiting { return }
        }
        drop(unsafe { Box::from_raw(self.io) });
    }
}

/// Windows wants to remove a device that one of our threads has open and may be waiting for, or to change its driver. That works only when nobody has it open.
pub(crate) struct Exit { wanted: OwnedHandle, closed: OwnedHandle, left: AtomicBool }
impl Exit {
    pub fn new() -> Option<Exit> {
        let event = || Some(own(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?));
        Some(Exit { wanted: event()?, closed: event()?, left: AtomicBool::new(false) })
    }
    /// On a thread of Windows: goes on when the file is closed.
    fn leave(&self) {
        self.left.store(true, SeqCst);
        let _ = unsafe { SetEvent(raw(&self.wanted)) };
        unsafe { WaitForSingleObject(raw(&self.closed), CLOSE_MS) };
    }
    /// Lets `f` use the device and closes it. None: Windows wanted that in the meantime, so stay away for `LEAVE_MS`.
    pub fn visit<T>(self: Arc<Exit>, mut slot: Slot, f: impl FnOnce(&mut Slot, &Exit) -> T) -> Option<T> {
        let me = self.clone();
        let watch = Watch::removal(slot.file(), move || me.leave());
        let result = f(&mut slot, &self);
        drop(slot);
        // Before the watch: dropping that waits for `leave`.
        let _ = unsafe { SetEvent(raw(&self.closed)) };
        drop(watch);
        (!self.left.load(SeqCst)).then_some(result)
    }
}

type Call = Box<dyn Fn(CM_NOTIFY_ACTION, &[u8]) + Send + Sync>;
/// Windows calls a function of ours, on a thread of its own, until this is dropped. Dropping waits for a call that is under way.
pub(crate) struct Watch { id: HCMNOTIFICATION, call: *mut Call }
impl Watch {
    /// Parts of an Apple keyboard that come and go. Other devices are no reason to ask it anything: a mouse that wakes up must not wake it too.
    pub fn collections(f: impl Fn() + Send + Sync + 'static) -> Option<Watch> {
        let what = CM_NOTIFY_FILTER_0 { DeviceInterface: CM_NOTIFY_FILTER_0_0 { ClassGuid: GUID_DEVINTERFACE_HID } };
        Watch::new(CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, what, Box::new(move |_, event| if keyboard(&path_in(event)).is_some() { f() }))
    }
    /// Somebody wants to remove this device or change its driver. That works only when all its files are closed, so `f` has to see to it before it returns.
    pub fn removal(file: HANDLE, f: impl Fn() + Send + Sync + 'static) -> Option<Watch> {
        Watch::new(CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE, CM_NOTIFY_FILTER_0 { DeviceHandle: CM_NOTIFY_FILTER_0_1 { hTarget: file } }, Box::new(move |a, _| if a == CM_NOTIFY_ACTION_DEVICEQUERYREMOVE { f() }))
    }
    fn new(kind: CM_NOTIFY_FILTER_TYPE, what: CM_NOTIFY_FILTER_0, f: Call) -> Option<Watch> {
        unsafe extern "system" fn called(_: HCMNOTIFICATION, context: *const c_void, action: CM_NOTIFY_ACTION, event: *const CM_NOTIFY_EVENT_DATA, size: u32) -> u32 {
            let event = if event.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(event.cast::<u8>(), size as usize) } };
            unsafe { (*context.cast::<Call>())(action, event) };
            ERROR_SUCCESS.0
        }
        let filter = CM_NOTIFY_FILTER { cbSize: size_of::<CM_NOTIFY_FILTER>() as u32, FilterType: kind, u: what, ..Default::default() };
        let mut w = Watch { id: HCMNOTIFICATION::default(), call: Box::into_raw(Box::new(f)) };
        (unsafe { CM_Register_Notification(&filter, Some(w.call.cast()), Some(called), &mut w.id) } == CR_SUCCESS).then_some(w)
    }
}
/// The path in a notice about an interface. It stands at the end and ends with a zero.
fn path_in(event: &[u8]) -> String {
    let from = offset_of!(CM_NOTIFY_EVENT_DATA, u) + offset_of!(CM_NOTIFY_EVENT_DATA_0_0, SymbolicLink);
    let text: Vec<u16> = event.get(from..).unwrap_or(&[]).as_chunks().0.iter().map(|b| u16::from_ne_bytes(*b)).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&text)
}
impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            if !self.id.is_invalid() { CM_Unregister_Notification(self.id); }
            drop(Box::from_raw(self.call));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Pipes::*;

    /// Dropping it unplugs the device.
    pub struct Reports(OwnedHandle);
    impl Reports { pub fn send(&self, report: &[u8]) -> Result<()> { unsafe { WriteFile(raw(&self.0), Some(report), Some(&mut 0), None) } } }
    /// A device that sends whatever the test says: the reading end of a pipe.
    pub fn pretend_device() -> (OwnedHandle, Reports) {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = wide(&format!(r"\\.\pipe\mbw-hid-{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed)));
        unsafe {
            let reader = CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED, PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE, 1, 512, 512, 0, None);
            let writer = CreateFileW(PCWSTR(name.as_ptr()), GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None).unwrap();
            (own(reader), Reports(own(writer)))
        }
    }

    /// One entry of a report: a number, or keys. `at`: byte (the number of the report is byte 0) and bit. `bits`: size.
    pub struct Part { pub report: u8, pub page: u16, pub usages: (u16, u16), pub at: (u16, u8), pub bits: u16, pub keys: bool }
    /// A collection that is not connected. Windows' own functions read it, but its form is not documented: it was read off the collections of this PC,
    /// and a later Windows may refuse it. Then only these tests stop working.
    pub fn made(page: u16, usage: u16, input: &[Part], feature: &[Part]) -> Layout {
        let mut b: Vec<u8> = b"HidP KDR".to_vec();
        let put = |b: &mut Vec<u8>, v: &[u16]| v.iter().for_each(|v| b.extend(v.to_le_bytes()));
        let (i, f) = (input.len() as u16, feature.len() as u16);
        let end = |parts: &[Part]| parts.iter().map(|p| p.at.0 + (p.at.1 as u16 + p.bits).div_ceil(8)).max().unwrap_or(0);
        put(&mut b, &[usage, page, 0, 0, 0, i, i, end(input), i, 0, i, 0, i, f, i + f, end(feature), 104 * (i + f), 1]);
        for p in input.iter().chain(feature) {
            let start = b.len();
            put(&mut b, &[p.page, u16::from_le_bytes([p.report, p.at.1]), p.bits, 1, p.at.0, p.bits, 2, 0, p.at.0 + (p.at.1 as u16 + p.bits).div_ceil(8), 0, page, usage]);
            let range = p.usages.0 != p.usages.1;
            put(&mut b, &[8 | if p.keys { 4 } else { 0 } | if range { 16 } else { 0 }, 0]);
            b.resize(start + 60, 0);
            put(&mut b, &[p.usages.0, p.usages.1, 0, 0, 0, 0, 0, p.usages.1 - p.usages.0]);
            let max = if p.keys { [0, p.usages.1 as u32] } else { [0, 0] };
            for v in max { b.extend(v.to_le_bytes()) }
            if !p.keys { b.extend(((1u32 << p.bits) - 1).to_le_bytes()) }
            b.resize(start + 104, 0);
        }
        put(&mut b, &[usage, page, 0, 0, 0, 0, 1, 0]);
        b.resize(b.len().next_multiple_of(8), 0);
        let made: Vec<u64> = b.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
        let mut l = Layout { data: PHIDP_PREPARSED_DATA(made.as_ptr() as isize), caps: HIDP_CAPS::default(), made };
        assert!(l.look(), "this Windows does not take the made-up collection any more");
        l
    }
    /// The keyboard's battery collection without Magic Utilities' driver, as it was read on this PC before that was installed.
    pub fn battery() -> Layout {
        let flag = |usage, bit| Part { report: 0x90, page: 0x85, usages: (usage, usage), at: (1, bit), bits: 1, keys: true };
        made(0xFF00, 0x14, &[flag(0x46, 0), flag(0x44, 1), flag(0x61, 2), Part { report: 0x90, page: 0x85, usages: (0x65, 0x65), at: (2, 0), bits: 8, keys: false }], &[])
    }
    /// Its media keys with that driver.
    pub fn media() -> Layout { made(0x0C, 1, &[Part { report: 3, page: 0x0C, usages: (0, 0x3FF), at: (1, 0), bits: 16, keys: true }], &[]) }
    /// And without: play, forward, back, next, previous.
    pub fn media_without_driver() -> Layout {
        let parts: Vec<Part> = [0xCD, 0xB3, 0xB4, 0xB5, 0xB6].into_iter().zip(0..).map(|(u, bit)| Part { report: 0x52, page: 0x0C, usages: (u, u), at: (1, bit), bits: 1, keys: true }).collect();
        made(0x0C, 1, &parts, &[])
    }

    #[test] fn reports_are_read_through_windows() {
        let l = battery();
        assert_eq!((l.caps.UsagePage, l.caps.Usage, l.length(HidP_Input), l.length(HidP_Feature), l.carries_keys()), (0xFF00, 0x14, 3, 0, false));
        assert_eq!((l.value_reports(HidP_Input, 0x85, 0x65), l.value_reports(HidP_Feature, 0x85, 0x65), l.value_reports(HidP_Input, 0x85, 0x64)), (vec![0x90], vec![], vec![]));
        assert_eq!((l.button_report(HidP_Input, 0x85, 0x44), l.button_report(HidP_Input, 0x85, 0x45)), (Some(0x90), None));
        assert_eq!((l.value(HidP_Input, 0x85, 0x65, &[0x90, 3, 0x56]), l.value(HidP_Input, 0x85, 0x65, &[0x91, 3, 0x56]), l.value(HidP_Input, 0x85, 0x65, &[0x90, 3])), (Some(0x56), None, None));
        assert_eq!(l.pressed(HidP_Input, 0x85, &mut [0x90, 3, 0x56]).unwrap(), [0x46, 0x44]);
        let m = media();
        assert_eq!(m.pressed(HidP_Input, 0x0C, &mut [3, 0x70, 0]).unwrap(), [0x70]);
        assert!(m.pressed(HidP_Input, 0x0C, &mut [3, 0, 0]).unwrap().is_empty()); assert_eq!(m.pressed(HidP_Input, 0x0C, &mut [4, 0x70, 0]), None);
        assert!(made(1, 6, &[], &[]).carries_keys() && made(7, 0, &[], &[]).carries_keys() && !m.carries_keys());
    }

    const KEYS: &str = "#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}";
    fn hid(id: &str, collection: u8) -> String { format!(r"\\?\HID#{id}&Col0{collection}#7&1&0&0000#{{4d1e55b2-f16f-11cf-88cb-001111000030}}") }
    #[test] fn a_phone_by_the_same_maker_is_no_keyboard() {
        const BT: &str = "{00001124-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&026c";
        const PHONE: &str = "{00001124-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&792d";
        let [usb, bluetooth, phone] = [GUID::from_u128(1), GUID::from_u128(2), GUID::from_u128(3)];
        let container = |p: &str| if p.contains("VID_05AC&PID_026C") { Some(usb) } else if p.contains("026c") { Some(bluetooth) } else if p.contains("792d") { Some(phone) } else if p.contains("0265") { Some(GUID::from_u128(4)) } else { None };
        let all = [hid("VID_05AC&PID_026C&MI_00", 2), hid("VID_05AC&PID_026C&MI_01", 1), hid("VID_046D&PID_C547&MI_01", 1), hid(BT, 1), hid(BT, 2), hid(PHONE, 1), hid("VID_05AC&PID_0265&MI_01", 1)];
        let look = |keyboards: &[&str]| find(&keyboards.iter().map(|k| format!(r"\\?\HID#{k}&Col01#7&1&0&0000{KEYS}")).collect::<Vec<_>>(), &all, container, |_| vec!["HidUsb".into()]);
        let k = look(&["VID_046D&PID_C547&MI_01", "VID_05AC&PID_026C&MI_01"]);
        assert_eq!(k.len(), 1); assert_eq!((k[0].product, k[0].bluetooth, k[0].container, &k[0].drivers[..]), (0x026C, false, usb, &["HidUsb".to_string()][..]));
        assert_eq!(k[0].collections, all[..2], "both interfaces of the keyboard and nothing else");
        // In a notebook all built-in devices are one device for Windows. Those of other makers are still not the keyboard's.
        let inside = find(&[format!(r"\\?\HID#VID_05AC&PID_026C#1&0&0000{KEYS}")], &[hid("VID_05AC&PID_026C&MI_00", 2), hid("VID_046D&PID_C547", 1), hid("VID_05AC&PID_0265", 1)], |_| Some(usb), |_| vec![]);
        assert_eq!(inside[0].collections, [hid("VID_05AC&PID_026C&MI_00", 2)]);
        let k = look(&[BT]); assert_eq!((k.len(), k[0].bluetooth, &k[0].collections[..]), (1, true, &all[3..5]));
        assert_eq!(look(&[BT, "VID_05AC&PID_026C&MI_01", BT]).len(), 2);
        assert!(look(&[]).is_empty(), "the phone alone"); assert!(look(&["VID_05AC&PID_0265&MI_01"]).is_empty(), "a trackpad"); assert!(look(&["VID_05AC&PID_0999&MI_01"]).is_empty(), "Windows does not know the device");
    }
    #[test] fn product_numbers() {
        assert_eq!(product(r"\\?\HID#VID_05AC&PID_026C&MI_01"), Some(0x026C)); assert_eq!(product("x_VID&0001004c_PID&026c&Col01"), Some(0x026C)); assert_eq!(product("x_VID&000205ac_pid&0255"), Some(0x0255));
        for no in ["", "VID_046D&PID_C547", "VID_05AC", "VID_05AC&PID_", "VID_05AC&PID_02", "VID_05AC&PID_wxyz", "VID_05AC&PID_\u{20AC}\u{20AC}"] { assert_eq!(product(no), None, "{no}") }
    }

    #[test] fn a_slot_never_waits_too_long() {
        let (device, keyboard) = pretend_device(); let mut s = Slot::new(device, 3).unwrap();
        assert_eq!(s.finish(0), Answer::Gone, "nothing was asked"); assert!(s.read()); assert!(!s.read(), "one request at a time");
        assert_eq!((s.finish(0), s.finish(30)), (Answer::Waiting, Answer::Waiting)); assert!(s.report().is_none());
        keyboard.send(&[3, 0x70, 0]).unwrap(); assert_eq!(s.finish(5000), Answer::Got); assert_eq!(s.report().unwrap(), [3, 0x70, 0]);
        // Shorter than the one before: no rest of that may be left.
        assert!(s.read()); keyboard.send(&[4]).unwrap(); assert_eq!(s.finish(5000), Answer::Got); assert_eq!(s.report().unwrap(), [4, 0, 0]);
        assert!(s.read()); drop(keyboard); assert_eq!(s.finish(5000), Answer::Gone); assert!(!s.read());
        // Asking something that is no HID device fails at once. That a keyboard answers is only seen where one is connected: `battery::sources`.
        let (device, _keyboard) = pretend_device(); let mut s = Slot::new(device, 3).unwrap(); assert!(!s.ask(HidP_Input, 0x90, 3) || s.finish(5000) == Answer::Gone);
        assert!(s.read()); let t = Instant::now(); drop(s); assert!(t.elapsed() < Duration::from_millis(900), "a request that is under way is cancelled");
    }
    /// The two numbers in Microsoft's documentation for IOCTL_HID_GET_FEATURE and IOCTL_HID_GET_INPUT_REPORT.
    #[test] fn the_codes_are_windows_own() { assert_eq!((question(HidP_Feature), question(HidP_Input)), (0x000B_0192, 0x000B_01A2)); }
    #[test] fn only_the_result_of_a_request_counts() {
        let is = |e: WIN32_ERROR| answer(Err(e.to_hresult().into())); assert_eq!(answer(Ok(())), Answer::Got); assert_eq!([is(ERROR_IO_INCOMPLETE), is(WIN32_ERROR(WAIT_TIMEOUT.0))], [Answer::Waiting; 2]);
        for gone in [ERROR_DEVICE_NOT_CONNECTED, ERROR_OPERATION_ABORTED, ERROR_GEN_FAILURE, ERROR_BROKEN_PIPE] { assert_eq!(is(gone), Answer::Gone) }
    }
    /// Windows asks in the middle of a question that the keyboard does not answer: the file is closed before Windows goes on, long before any time limit.
    #[test] fn a_visit_ends_when_windows_wants_the_device() {
        let (device, keyboard) = pretend_device(); let exit = Arc::new(Exit::new().unwrap()); let (e, (tx, asked)) = (exit.clone(), std::sync::mpsc::channel());
        let visit = std::thread::spawn(move || e.visit(Slot::new(device, 3).unwrap(), |s, e| { assert!(s.read()); tx.send(()).unwrap(); s.finish_unless(e, 60_000) }));
        asked.recv().unwrap(); let t = Instant::now(); exit.leave(); assert!(t.elapsed() < Duration::from_millis(CLOSE_MS as u64 - 100)); assert!(keyboard.send(&[3, 0x70, 0]).is_err(), "closed"); assert_eq!(visit.join().unwrap(), None);
        // Nobody asks: the answer counts, and one that does not come ends with the time limit.
        let (device, keyboard) = pretend_device(); let exit = Arc::new(Exit::new().unwrap());
        assert_eq!(exit.visit(Slot::new(device, 3).unwrap(), |s, e| { assert!(s.read()); let none = s.finish_unless(e, 30); keyboard.send(&[3, 0x70, 0]).unwrap(); (none, s.finish_unless(e, 60_000), s.report().unwrap().to_vec()) }), Some((Answer::Waiting, Answer::Got, vec![3, 0x70, 0])));
    }
    #[test] fn notices_name_the_device() {
        let event = |path: &str| { let at = offset_of!(CM_NOTIFY_EVENT_DATA, u) + offset_of!(CM_NOTIFY_EVENT_DATA_0_0, SymbolicLink); let mut b = vec![0u8; at]; b.extend(wide(path).iter().flat_map(|c| c.to_ne_bytes())); b };
        for path in [hid("VID_05AC&PID_026C&MI_01", 1), hid("{00001124-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&026c", 2), String::new()] { assert_eq!(path_in(&event(&path)), path); }
        assert_eq!(product(&path_in(&event(&hid("VID_046D&PID_C547&MI_01", 1)))), None, "a mouse by somebody else");
        // Only the keyboard's own notices are passed on, or every mouse that wakes up would wake it as well.
        let calls: &'static AtomicU32 = Box::leak(Box::default()); let w = Watch::collections(|| { calls.fetch_add(1, Relaxed); }).unwrap(); let say = |id| unsafe { (*w.call)(CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL, &event(&hid(id, 1))) };
        say("VID_046D&PID_C547&MI_01"); say("VID_05AC&PID_0265&MI_01"); assert_eq!(calls.load(Relaxed), 0); say("VID_05AC&PID_026C&MI_01"); assert_eq!(calls.load(Relaxed), 1);
        for n in 0..40 { assert_eq!(path_in(&[0xFF; 40][..n]).chars().count(), n.saturating_sub(24) / 2); }
    }
    #[test] fn watching_starts_and_ends() {
        let t = Instant::now(); let calls: &'static Mutex<u32> = Box::leak(Box::default());
        for _ in 0..20 { assert!(Watch::collections(move || *calls.lock().unwrap() += 1).is_some()) }
        assert!(t.elapsed() < Duration::from_secs(10)); assert!(Watch::removal(HANDLE::default(), || {}).is_none());
        for k in keyboards() { for c in &k.collections { if let Some((file, _)) = open(c, true) { assert!(Watch::removal(raw(&file), || panic!("nobody removes it")).is_some()) } } }
    }
    /// Reads what this PC's Apple keyboard declares. The example prints it.
    #[test] fn this_pc() {
        for k in keyboards() {
            assert!(!k.collections.is_empty() && !k.drivers.is_empty());
            let layouts: Vec<Layout> = k.collections.iter().filter_map(|c| Some(open(c, false)?.1)).collect();
            assert_eq!(layouts.iter().filter(|l| l.carries_keys()).count(), 1);
            for c in &k.collections { if let Some((_, l)) = open(c, true) { assert!(!l.carries_keys(), "Windows lets nobody read the keys") } }
        }
    }
}
