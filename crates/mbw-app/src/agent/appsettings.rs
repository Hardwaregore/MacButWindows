#![allow(unsafe_code)]
//! cmd+comma in programs that have no shortcut of their own for their settings.
use mbw_core::context::{AppKind, Name, classify_app};
use mbw_win::{launch, log};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::FOLDERID_System;
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::PWSTR;

/// cmd+comma for Explorer and Firefox. Chromium browsers open no chrome:// address that another program gives them. Looks at the window in front itself; does nothing for other apps.
pub fn open_for_front_app() {
    let Some((class, program)) = look(unsafe { GetForegroundWindow() }) else { return };
    let Some(mut command) = command(kind(class, &program), program, launch::known_folder(&FOLDERID_System)) else { return };
    // Nobody waits for the program, and nobody ends it with us.
    if let Err(e) = command.spawn() { log::note("settings of an app did not open", e.raw_os_error().unwrap_or(0) as i64) }
}

/// The window's class and the program it belongs to. The path comes from Windows, never from a text in the window.
fn look(w: HWND) -> Option<(Name, PathBuf)> {
    unsafe {
        let (mut class, mut pid) = ([0u16; 64], 0);
        let n = GetClassNameW(w, &mut class).max(0) as usize;
        if GetWindowThreadProcessId(w, Some(&mut pid)) == 0 { return None }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        found.ok()?;
        Some((Name::from_utf16(&class[..n]), OsString::from_wide(&path[..len as usize]).into()))
    }
}
/// The same decision that the engine made when it handed us the key.
fn kind(class: Name, program: &std::path::Path) -> AppKind {
    let file: Vec<u16> = program.file_name().map(|f| std::os::windows::ffi::OsStrExt::encode_wide(f).collect()).unwrap_or_default();
    classify_app(class.as_str(), Name::from_utf16(&file).as_str())
}
fn command(kind: AppKind, program: PathBuf, system: Option<PathBuf>) -> Option<Command> {
    let (program, args) = match kind {
        AppKind::Explorer => (system?.join("rundll32.exe"), &["shell32.dll,Options_RunDLL", "0"][..]),
        AppKind::Firefox => (program, &["about:preferences"][..]),
        _ => return None,
    };
    // By full path. And with Windows' usual error boxes, or the program would inherit that we have none (DESIGN 13.3).
    if !program.is_absolute() { return None }
    let mut c = Command::new(program);
    c.args(args).creation_flags(CREATE_DEFAULT_ERROR_MODE.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(kind: AppKind) -> Option<(String, Vec<String>)> {
        let c = command(kind, r"C:\Apps\browser.exe".into(), Some(r"C:\Windows\System32".into()))?;
        Some((c.get_program().to_string_lossy().into_owned(), c.get_args().map(|a| a.to_string_lossy().into_owned()).collect()))
    }
    #[test] fn two_kinds_of_apps_and_no_other() {
        let is = |kind, program: &str, args: &[&str]| assert_eq!(asked(kind), Some((program.to_string(), args.iter().map(|a| a.to_string()).collect())));
        is(AppKind::Explorer, r"C:\Windows\System32\rundll32.exe", &["shell32.dll,Options_RunDLL", "0"]);
        is(AppKind::Firefox, r"C:\Apps\browser.exe", &["about:preferences"]);
        use AppKind::*;
        for other in [Normal, Tabs, Dialog, Tool, OwnKeys, WindowsTerminal, Console, Mintty, OtherTerminal, CodeEditor, Claude, VisualStudio, Excel, Mail, Outlook, Chromium, JetBrains, Calculator] { assert_eq!(asked(other), None, "{other:?}") }
    }
    #[test] fn only_a_full_path_is_started() {
        assert!(command(AppKind::Firefox, "firefox.exe".into(), None).is_none());
        assert!(command(AppKind::Firefox, "".into(), None).is_none());
        assert!(command(AppKind::Explorer, r"C:\Windows\explorer.exe".into(), None).is_none(), "no system folder");
    }
    #[test] fn windows_names_the_programs() {
        let name = |s: &str| Name::from_utf16(&s.encode_utf16().collect::<Vec<_>>());
        for (class, program, want) in [
            ("CabinetWClass", r"C:\Windows\explorer.exe", AppKind::Explorer), ("Progman", r"C:\Windows\explorer.exe", AppKind::Explorer),
            ("MozillaWindowClass", r"C:\Program Files\Mozilla Firefox\FIREFOX.EXE", AppKind::Firefox), ("Chrome_WidgetWin_1", r"C:\Program Files\Google\Chrome\Application\chrome.exe", AppKind::Chromium),
            ("SomeClass", r"C:\Apps\some.exe", AppKind::Normal),
        ] { assert_eq!(kind(name(class), std::path::Path::new(program)), want, "{class}") }
    }
    #[test] fn a_window_leads_to_its_program() {
        // The desktop belongs to Windows itself, whose path we do not get. Our own window does.
        let w = mbw_win::pump::window(Default::default(), windows::Win32::UI::WindowsAndMessaging::WS_POPUP, "appsettings test").unwrap();
        let (class, program) = look(w.h()).unwrap();
        assert_eq!((class.as_str(), program), ("macbutwindows", launch::own_exe()));
        unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(w.h()).unwrap() }
        assert!(look(w.h()).is_none() && look(HWND::default()).is_none());
    }
}
