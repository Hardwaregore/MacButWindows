//! The real calls behind `Pc`. Not compiled into tests. The test `nothing_else_can_do_these_things` keeps them out of all other files.
#![allow(unsafe_code)]
use super::{End, Pc, Stays, Target, Unit, Veto, veto};
use mbw_win::{log, pump, wide};
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES, SetSuspendState};
use windows::Win32::System::Shutdown::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

pub struct ThisPc;
impl Pc for ThisPc {
    // The numbers below 8 are the mouse buttons.
    fn keys_held(&self) -> bool { (8..255).any(|vk| unsafe { GetAsyncKeyState(vk) } < 0) }

    /// Asked through a window of our own. Sent to all windows, a program that hangs would do it again when it wakes up.
    fn displays_off(&self) -> bool {
        const OFF: isize = 2;
        let Ok(w) = pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "") else { return false };
        unsafe {
            DefWindowProcW(w.h(), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(OFF));
            let _ = DestroyWindow(w.h());
        }
        true
    }
    fn sleep(&self) -> bool {
        let mut can = SYSTEM_POWER_CAPABILITIES::default();
        if !unsafe { GetPwrCapabilities(&mut can) } { return false }
        // Modern Standby: such a PC goes to sleep when its displays go off, and has no other sleep.
        if can.AoAc { return self.displays_off() }
        // Without this, Windows might hibernate instead.
        if !(can.SystemS1 || can.SystemS2 || can.SystemS3) { return false }
        may_shut_down() && unsafe { SetSuspendState(false, false, false) }
    }
    /// Without the flags for it, Windows asks every program first, and refuses while somebody else is signed in, whose programs could not ask anyone.
    fn end(&self, how: End) -> Result<(), Stays> {
        if !may_shut_down() { return Err(Stays::Refused) }
        let how = match how { End::Restart => SHUTDOWN_RESTART, End::ShutDown => SHUTDOWN_POWEROFF };
        let reason = SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED;
        match WIN32_ERROR(unsafe { InitiateShutdownW(None, None, 0, how, reason) }) {
            ERROR_SUCCESS => Ok(()),
            ERROR_SHUTDOWN_USERS_LOGGED_ON => Err(Stays::OthersSignedIn),
            ERROR_SHUTDOWN_IN_PROGRESS | ERROR_SHUTDOWN_IS_SCHEDULED => Err(Stays::EndsAlready),
            e => { log::note("pc: Windows stays on", e.0 as i64); Err(Stays::Refused) }
        }
    }
    fn eject(&self, what: &Target) -> Result<(), Veto> {
        match what { Target::Device(id) => device(id), Target::Medium(units) => medium(units) }
    }
}

/// Every user has this right, but it has to be switched on.
fn may_shut_down() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() { return false }
        let _close = OwnedHandle::from_raw_handle(token.0);
        let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        // The second call also succeeds when the user does not have the right. Only the error code tells.
        LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut p.Privileges[0].Luid).is_ok() && AdjustTokenPrivileges(token, false, Some(&p), 0, None, None).is_ok() && GetLastError() != ERROR_NOT_ALL_ASSIGNED
    }
}

/// As with "Safely Remove Hardware": Windows asks the programs, writes everything to the drive and lets go of it.
fn device(id: &str) -> Result<(), Veto> {
    let (id, mut node, mut kind, mut name) = (wide(id), 0, PNP_VetoTypeUnknown, [0u16; 512]);
    unsafe {
        if CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS { return Err(Veto::Other) }
        // With these two, Windows shows no message of its own.
        let r = CM_Request_Device_EjectW(node, Some(&mut kind), Some(&mut name), 0);
        if r == CR_SUCCESS && kind == PNP_VetoTypeUnknown { return Ok(()) }
        log::note("eject: refused by Windows", i64::from(r.0) * 100 + i64::from(kind.0));
    }
    Err(veto(kind, &String::from_utf16_lossy(name.split(|c| *c == 0).next().unwrap_or_default())))
}
/// A volume can be locked only while nobody uses it. The locks end with the handles, so if anything fails before the first drive opens, everything
/// is as before. That is why all volumes of all drives are locked first.
fn medium(units: &[Unit]) -> Result<(), Veto> {
    let open = |v: &String| {
        let with = |access: GENERIC_ACCESS_RIGHTS| File::options().access_mode(access.0).open(v.trim_end_matches('\\'));
        with(GENERIC_READ | GENERIC_WRITE).or_else(|_| with(GENERIC_READ)) // discs cannot be opened for writing
    };
    let open: Vec<Vec<File>> = units.iter().filter(|u| !u.volumes.is_empty()).map(|u| u.volumes.iter().map(open).collect()).collect::<Result<_, _>>().map_err(|e| if e.kind() == std::io::ErrorKind::PermissionDenied { Veto::Rights } else { Veto::Other })?;
    if !open.iter().flatten().all(|v| tell(v, FSCTL_LOCK_VOLUME, &[])) { return Err(Veto::InUse) }
    if !open.iter().flatten().all(|v| tell(v, FSCTL_DISMOUNT_VOLUME, &[])) { return Err(Veto::Other) }
    let eject = |first: &&File| {
        tell(first, IOCTL_STORAGE_MEDIA_REMOVAL, &[0]); // the drive may open. Not every drive knows this
        tell(first, IOCTL_STORAGE_EJECT_MEDIA, &[])
    };
    match open.iter().filter_map(|volumes| volumes.first()).filter(eject).count() {
        0 => Err(Veto::Other),
        n if n < open.len() => Err(Veto::Partly),
        _ => Ok(()),
    }
}
fn tell(volume: &File, what: u32, with: &[u8]) -> bool {
    let (mut n, data) = (0, (!with.is_empty()).then_some(with.as_ptr().cast()));
    unsafe { DeviceIoControl(HANDLE(volume.as_raw_handle()), what, data, with.len() as u32, None, 0, Some(&mut n), None) }.is_ok()
}
