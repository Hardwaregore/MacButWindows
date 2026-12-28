//! Live test for the user: does an Apple keyboard tell Windows anything when fn or Eject is pressed?
//! `cargo run --release -p mbw-win --example fnwatch [seconds]`
//!
//! It cannot show what is typed. Collections that carry keys are skipped, and of every other report only its number and length are printed,
//! never its content.
use std::time::{Duration, Instant};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForMultipleObjects};
use windows::core::PCWSTR;

const APPLE: [&str; 3] = ["vid_05ac", "vid&0001004c", "vid&000205ac"];

fn main() {
    let seconds = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20).clamp(1, 600);
    let mut watched: Vec<Collection> = apple_collections().iter().filter_map(|path| Collection::open(path)).take(60).collect();
    watched.retain_mut(Collection::ask);
    if watched.is_empty() { return println!("No Apple keyboard found that can be watched.") }

    println!("\nFor {seconds} seconds: press fn, hold fn and press F1, press Eject. Do each one a few times.");
    let (start, mut reports) = (Instant::now(), 0);
    let end = Duration::from_secs(seconds);
    while start.elapsed() < end && !watched.is_empty() {
        let events: Vec<HANDLE> = watched.iter().map(|c| c.event).collect();
        let i = unsafe { WaitForMultipleObjects(&events, false, 200) }.0 as usize; // 200 ms: then look at the clock
        let Some(c) = watched.get_mut(i) else { continue };
        if let Some(line) = c.report() { reports += 1; println!("{:>6} ms  {line}", start.elapsed().as_millis()) }
        if !c.ask() { println!("{} was disconnected", c.name); watched.remove(i); }
    }
    println!("{reports} reports");
}

/// Everything the present Apple keyboards offer to programs: keys, media keys, battery and so on.
fn apple_collections() -> Vec<Vec<u16>> {
    let mut list = vec![];
    unsafe {
        let (hid, mut len) = (HidD_GetHidGuid(), 0);
        if CM_Get_Device_Interface_List_SizeW(&mut len, &hid, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) == CR_SUCCESS {
            list = vec![0u16; len as usize];
            if CM_Get_Device_Interface_ListW(&hid, PCWSTR::null(), &mut list, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS { list.clear() }
        }
    }
    let is_apple = |path: &&[u16]| { let path = String::from_utf16_lossy(path).to_lowercase(); APPLE.iter().any(|id| path.contains(id)) };
    list.split(|&c| c == 0).filter(is_apple).map(|path| [path, &[0]].concat()).collect()
}

/// One readable collection with one read under way. Windows writes to `buffer` and `io` at any time, so both stay where they are.
struct Collection { file: HANDLE, event: HANDLE, name: String, buffer: Vec<u8>, io: Box<OVERLAPPED> }
impl Collection {
    fn open(path: &[u16]) -> Option<Collection> {
        let text = String::from_utf16_lossy(path).to_lowercase();
        let device = text.split('#').nth(1).unwrap_or("?").to_string();
        unsafe {
            let Ok(file) = CreateFileW(PCWSTR(path.as_ptr()), GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) else {
                println!("not watched: {device}, Windows keeps it for itself");
                return None;
            };
            let event = CreateEventW(None, true, false, PCWSTR::null()).unwrap_or_default();
            let mut c = Collection { file, event, name: String::new(), buffer: vec![], io: Box::new(OVERLAPPED { hEvent: event, ..Default::default() }) };
            let (mut parsed, mut caps) = (PHIDP_PREPARSED_DATA::default(), HIDP_CAPS::default());
            if event.is_invalid() || !HidD_GetPreparsedData(file, &mut parsed) { return None }
            let known = HidP_GetCaps(parsed, &mut caps) == HIDP_STATUS_SUCCESS;
            HidD_FreePreparsedData(parsed);
            if !known || caps.InputReportByteLength == 0 { return None }
            if carries_keys(caps.UsagePage, caps.Usage) { println!("not watched: {device}, it carries the typed keys"); return None }
            c.name = format!("{:04x}:{:04x}", caps.UsagePage, caps.Usage);
            c.buffer = vec![0; caps.InputReportByteLength as usize];
            println!("watching {} ({device})", c.name);
            Some(c)
        }
    }
    /// Waits for the next report. False: the keyboard is gone.
    fn ask(&mut self) -> bool {
        unsafe {
            let _ = ResetEvent(self.event);
            match ReadFile(self.file, Some(&mut self.buffer), None, Some(&mut *self.io)) { Ok(()) => true, Err(e) => e.code() == ERROR_IO_PENDING.to_hresult() }
        }
    }
    /// The report that has just arrived, without its content.
    fn report(&self) -> Option<String> {
        let mut length = 0;
        unsafe { GetOverlappedResult(self.file, &*self.io, &mut length, false) }.ok()?;
        Some(format!("{} sent report {:#04x}, {length} bytes", self.name, self.buffer.first()?))
    }
}
impl Drop for Collection {
    fn drop(&mut self) {
        unsafe {
            // The buffer may be freed only when Windows has let go of it.
            if CancelIoEx(self.file, Some(&*self.io)).is_ok() { let _ = GetOverlappedResult(self.file, &*self.io, &mut 0, true); }
            let _ = CloseHandle(self.file);
            let _ = CloseHandle(self.event);
        }
    }
}

/// Keyboard and keypad collections, and everything else on the page of plain keys.
fn carries_keys(page: u16, usage: u16) -> bool { page == 0x07 || page == 0x01 && matches!(usage, 0x06 | 0x07) }

#[cfg(test)]
mod tests {
    use super::carries_keys;
    #[test] fn collections_with_keys_are_never_read() {
        assert!(carries_keys(1, 6) && carries_keys(1, 7) && carries_keys(7, 0));
        assert!(!carries_keys(0x0C, 1) && !carries_keys(0xFF00, 6) && !carries_keys(0xFF00, 0x14));
    }
}
