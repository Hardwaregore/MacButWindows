//! The user behind the desktop, and starting our own helpers with that user's normal rights.
use crate::wide;
use std::ffi::{OsString, c_void};
use std::fs::File;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, READ_CONTROL, WRITE_DAC, WRITE_OWNER};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock, SetEnvironmentVariableW};
use windows::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
use windows::Win32::System::SystemServices::PROCESS_MITIGATION_REDIRECTION_TRUST_POLICY;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, GUID, PCWSTR, PWSTR, Result, w};

/// Held by the guard for as long as it runs.
pub const GUARD_MUTEX: PCWSTR = w!(r"Local\MacButWindows.guard");
const PEEK: &str = "PowerToys.Peek.UI.exe";

pub(crate) fn own(h: HANDLE) -> OwnedHandle { unsafe { OwnedHandle::from_raw_handle(h.0) } }
pub(crate) fn raw(h: &OwnedHandle) -> HANDLE { HANDLE(h.as_raw_handle()) }
pub(crate) fn wide_path(p: &Path) -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() }

/// Taken from Explorer's process, so it is right even when the engine runs under another account.
/// `roaming` and `local` are the user's AppData folders; our own folder in each is called `MacButWindows`.
pub struct DesktopUser { pub sid: String, pub roaming: PathBuf, pub local: PathBuf, token: OwnedHandle }
impl DesktopUser {
    /// None while Explorer is not running yet. Retry; never fall back to our own token.
    pub fn find() -> Option<DesktopUser> {
        let (_, theirs) = shell(PROCESS_QUERY_LIMITED_INFORMATION)?;
        let mut token = HANDLE::default();
        unsafe { DuplicateTokenEx(raw(&theirs), TOKEN_QUERY | TOKEN_IMPERSONATE, None, SecurityImpersonation, TokenImpersonation, &mut token) }.ok()?;
        Some(DesktopUser {
            token: own(token),
            sid: sid(&theirs)?,
            roaming: folder_of(&FOLDERID_RoamingAppData, Some(&theirs))?,
            local: folder_of(&FOLDERID_LocalAppData, Some(&theirs))?,
        })
    }
    /// Runs `f` on this thread with the user's normal rights. All file writes of the engine go through here.
    pub fn as_user<R>(&self, f: impl FnOnce() -> R) -> Result<R> {
        struct Back;
        // Should this ever fail, the thread is left with fewer rights, never with more.
        impl Drop for Back { fn drop(&mut self) { let _ = unsafe { RevertToSelf() }; } }
        unsafe { SetThreadToken(None, Some(raw(&self.token)))? };
        let _back = Back;
        Ok(f())
    }
}

/// Explorer's process, opened with `access`, and its token.
/// None as well when Explorer itself was started as administrator: then it has no normal rights to lend us.
fn shell(access: PROCESS_ACCESS_RIGHTS) -> Option<(OwnedHandle, OwnedHandle)> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid)) };
    if pid == 0 { return None }
    let process = own(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | access, false, pid) }.ok()?);
    let token = token_of(raw(&process), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE)?;
    // Without UAC every token is of the default type, and Explorer's rights are all there are.
    let kind: TOKEN_ELEVATION_TYPE = token_fact(&token, TokenElevationType)?;
    (kind != TokenElevationTypeFull).then_some((process, token))
}
fn token_of(process: HANDLE, access: TOKEN_ACCESS_MASK) -> Option<OwnedHandle> {
    let mut t = HANDLE::default();
    unsafe { OpenProcessToken(process, access, &mut t) }.ok()?;
    Some(own(t))
}
fn token_fact<T: Default>(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> Option<T> {
    let (mut t, mut n) = (T::default(), 0);
    unsafe { GetTokenInformation(raw(token), class, Some((&raw mut t).cast()), size_of::<T>() as u32, &mut n) }.ok()?;
    Some(t)
}
/// The identity a token carries in `class`: `TokenUser` or `TokenIntegrityLevel`. Both answers start with the same structure.
fn token_sid<R>(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS, f: impl FnOnce(PSID) -> Option<R>) -> Option<R> {
    let (mut buf, mut n) = ([0u64; 32], 0); // an identity takes at most 68 bytes
    unsafe {
        GetTokenInformation(raw(token), class, Some(buf.as_mut_ptr().cast()), size_of_val(&buf) as u32, &mut n).ok()?;
        f((*buf.as_ptr().cast::<SID_AND_ATTRIBUTES>()).Sid)
    }
}
fn sid(token: &OwnedHandle) -> Option<String> { token_sid(token, TokenUser, sid_text) }
pub(crate) fn sid_text(s: PSID) -> Option<String> {
    unsafe {
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(s, &mut text).ok()?;
        let r = text.to_string().ok();
        LocalFree(Some(HLOCAL(text.0.cast())));
        r
    }
}
fn integrity(token: &OwnedHandle) -> Option<u32> {
    token_sid(token, TokenIntegrityLevel, |s| unsafe { Some(*GetSidSubAuthority(s, *GetSidSubAuthorityCount(s) as u32 - 1)) })
}

/// One of Windows' own folders (`FOLDERID_..`) for the user this process runs as; the engine's own user folders are in `DesktopUser`.
/// Asked from Windows, never read from the environment, which any program of the user can change.
pub fn known_folder(id: &GUID) -> Option<PathBuf> { folder_of(id, None) }
fn folder_of(id: &GUID, token: Option<&OwnedHandle>) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, token.map(raw)).ok()?;
        let s = OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        Some(s.into())
    }
}
/// With a closing zero.
fn system_folder() -> Vec<u16> {
    let mut b = vec![0u16; MAX_PATH as usize + 1];
    let n = unsafe { GetSystemDirectoryW(Some(&mut b)) } as usize;
    b.truncate(if n < b.len() { n } else { 0 });
    b.push(0);
    b
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Helper { Agent, Settings, ForceQuit, Eject, Power }
pub struct Child { pub pid: u32, process: OwnedHandle }
impl Child {
    pub fn is_alive(&self) -> bool { unsafe { WaitForSingleObject(raw(&self.process), 0) == WAIT_TIMEOUT } }
    pub fn kill(&self) { let _ = unsafe { TerminateProcess(raw(&self.process), 1) }; }
}
/// Starts our own program, nothing else, as a child of Explorer, and allows it to come to the front.
/// The closed enum is the point: there is no way to pass a command.
pub fn start_helper(user: &DesktopUser, h: Helper) -> Result<Child> {
    let child = spawn(user, match h { Helper::Agent => "--agent", Helper::Settings => "--settings", Helper::ForceQuit => "--force-quit", Helper::Eject => "--eject", Helper::Power => "--power" })?;
    // Windows agrees only while the user's last input was for us. Otherwise the window blinks in the taskbar.
    let _ = unsafe { AllowSetForegroundWindow(child.pid) };
    Ok(child)
}
fn spawn(user: &DesktopUser, args: &'static str) -> Result<Child> {
    let (explorer, token) = shell(PROCESS_CREATE_PROCESS).ok_or(Error::from(ERROR_NOT_READY))?;
    if sid(&token).as_ref() != Some(&user.sid) { return Err(ERROR_ACCESS_DENIED.into()) }
    let exe = own_exe();
    let mut line = wide(&format!("\"{}\" {args}", exe.display()));
    let explorer = raw(&explorer);
    unsafe {
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size); // only asks for the size
        let mut buf = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
        let mut pi = PROCESS_INFORMATION::default();
        let r = UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, Some((&raw const explorer).cast()), size_of::<HANDLE>(), None, None).and_then(|()| {
            // The user's own variables, not ours: we may run under another account, and the helper hands them on to the programs it starts.
            let mut env: *mut c_void = std::ptr::null_mut();
            CreateEnvironmentBlock(&mut env, Some(raw(&token)), false)?;
            let mut si = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_FORCEOFFFEEDBACK; // no busy pointer for a helper without a window
            let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED;
            let r = CreateProcessW(PCWSTR(wide_path(&exe).as_ptr()), Some(PWSTR(line.as_mut_ptr())), None, None, false, flags, Some(env), PCWSTR(system_folder().as_ptr()), &si.StartupInfo, &mut pi);
            let _ = DestroyEnvironmentBlock(env);
            r
        });
        DeleteProcThreadAttributeList(list);
        r?;
        let (thread, child) = (own(pi.hThread), Child { pid: pi.dwProcessId, process: own(pi.hProcess) });
        failed("helper: its token", give_token(&child.process, &user.sid)); // it can do most of its work without
        if ResumeThread(raw(&thread)) == u32::MAX { let e = Error::from_thread(); child.kill(); return Err(e) }
        Ok(child)
    }
}

/// A token made by an administrator can be changed only by administrators, even if it carries nothing but the user's normal rights. The helper could then not switch on
/// the right to shut down the PC. This gives it to the user, with the rules that a program started by Explorer has.
fn give_token(process: &OwnedHandle, user_sid: &str) -> Result<()> {
    let token = token_of(raw(process), TOKEN_ACCESS_MASK((READ_CONTROL | WRITE_DAC | WRITE_OWNER).0)).ok_or_else(Error::from_thread)?;
    let rules = wide(&format!("D:(A;;0xf01ff;;;{user_sid})(A;;0xf01ff;;;SY)(A;;0xf01ff;;;BA)S:(ML;;NW;;;ME)"));
    let mut all = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(rules.as_ptr()), SDDL_REVISION_1, &mut all, None)?;
        // One after the other: should Windows refuse the label, the rest still helps.
        let r = SetKernelObjectSecurity(raw(&token), DACL_SECURITY_INFORMATION, all).and(SetKernelObjectSecurity(raw(&token), LABEL_SECURITY_INFORMATION, all));
        LocalFree(Some(HLOCAL(all.0)));
        r
    }
}

pub fn is_elevated() -> bool {
    token_of(unsafe { GetCurrentProcess() }, TOKEN_QUERY).and_then(|t| token_fact::<TOKEN_ELEVATION>(&t, TokenElevation)).is_some_and(|e| e.TokenIsElevated != 0)
}
/// From `QueryFullProcessImageNameW`, which follows a rename of the running file. `GetModuleFileNameW` keeps the old path.
/// Empty if Windows does not say: every use of an empty path fails, which is better than a wrong one.
pub fn own_exe() -> PathBuf {
    let mut b = vec![0u16; 32768];
    let mut n = b.len() as u32;
    match unsafe { QueryFullProcessImageNameW(GetCurrentProcess(), PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n) } { Ok(()) => OsString::from_wide(&b[..n as usize]).into(), Err(_) => PathBuf::new() }
}
/// The path of our own program and the file itself, open for reading. While it is open nobody can rename, delete, replace or change the file, or
/// rename its folder. An error if something else has taken the place of the running program.
pub fn hold_own_exe() -> std::io::Result<(PathBuf, File)> {
    let path = own_exe();
    let file = hold(&path)?;
    if is_own_image(&file) { Ok((path, file)) } else { Err(std::io::Error::other("not the running program")) }
}
fn hold(path: &Path) -> std::io::Result<File> { File::options().access_mode((GENERIC_READ | GENERIC_EXECUTE).0).share_mode(FILE_SHARE_READ.0).open(path) }
/// The path alone proves nothing: if the program has a second name (a hard link), the first can be given to another file while we run, and
/// `own_exe` still reports it.
fn is_own_image(file: &File) -> bool {
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" { fn NtQueryInformationProcess(process: HANDLE, class: u32, data: *mut c_void, len: u32, used: *mut u32) -> NTSTATUS; }
    const PROCESS_IMAGE_FILE_MAPPING: u32 = 44; // not in Microsoft's documentation. Should it ever go away, the answer is no
    let mut h = HANDLE(file.as_raw_handle());
    unsafe { NtQueryInformationProcess(GetCurrentProcess(), PROCESS_IMAGE_FILE_MAPPING, (&raw mut h).cast(), size_of::<HANDLE>() as u32, std::ptr::null_mut()) }.is_ok()
}
/// The process has higher rights than we do. True as well if we cannot find out.
pub fn is_higher(pid: u32) -> bool {
    let ours = token_of(unsafe { GetCurrentProcess() }, TOKEN_QUERY).and_then(|t| integrity(&t));
    let theirs = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(own).and_then(|p| token_of(raw(&p), TOKEN_QUERY)).and_then(|t| integrity(&t));
    match (ours, theirs) { (Some(a), Some(b)) => b > a, _ => true }
}
/// PowerToys Peek is running.
pub fn peek_runs() -> bool { runs(PEEK) }
/// A program with this file name is running.
pub(crate) fn runs(exe: &str) -> bool { processes(|p| exe_file(p).eq_ignore_ascii_case(exe)) }
fn exe_file(p: &PROCESSENTRY32W) -> String { String::from_utf16_lossy(p.szExeFile.split(|c| *c == 0).next().unwrap_or_default()) }
/// True as soon as `f` says so for one running process.
fn processes(mut f: impl FnMut(&PROCESSENTRY32W) -> bool) -> bool {
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(own) else { return false };
        let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(raw(&list), &mut p).is_ok();
        while more {
            if f(&p) { return true }
            more = Process32NextW(raw(&list), &mut p).is_ok();
        }
        false
    }
}
/// Lets only one process at a time do something: be the guard, show the settings window. Whoever holds it lets go by dropping it or by ending.
pub struct Claim(#[allow(dead_code)] OwnedHandle);
impl Claim {
    /// None: another process has it. If that one runs as administrator, Windows answers with "access denied".
    pub fn take(name: PCWSTR) -> Option<Claim> {
        unsafe {
            let claim = CreateMutexW(None, false, name).map(own).ok()?;
            (GetLastError() != ERROR_ALREADY_EXISTS).then_some(Claim(claim))
        }
    }
}
/// A copy of the app is running in this session. Access denied counts: then it runs as administrator.
pub fn guard_runs() -> bool { mutex_exists(GUARD_MUTEX) }
fn mutex_exists(name: PCWSTR) -> bool { match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, name) } { Ok(m) => { drop(own(m)); true } Err(e) => e != ERROR_FILE_NOT_FOUND.into() } }

/// Windows' own code finds some of its DLLs through these variables, by full path, so nothing below would stop a wrong one. Any program of the user can set them
/// for all programs that start later, also for those with administrator rights. The engine gets them from the guard.
fn right_variables() {
    let mut b = [0u16; MAX_PATH as usize + 1];
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut b)) } as usize;
    if n < 3 || n >= b.len() { return failed("harden: Windows' folder", Err(ERROR_BAD_PATHNAME.into())) }
    let drive = [b[0], b[1], 0]; // "C:"
    for (name, value) in [(w!("SystemRoot"), &b[..]), (w!("windir"), &b[..]), (w!("SystemDrive"), &drive[..])] { failed("harden: variables", unsafe { SetEnvironmentVariableW(name, PCWSTR(value.as_ptr())) }) }
}
/// Call first in every role: DLLs from System32 only, no error boxes, no memory in crash reports.
/// `trusted`: guard, engine and installer. They also take Windows' folder from Windows, and refuse folder links made by normal users. Never in a helper: there it would break the user's own
/// links, and every program the helper starts would inherit it.
pub fn harden_process(trusted: bool) {
    unsafe {
        failed("harden: dlls", SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32));
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        failed("harden: crash reports", WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP));
        if trusted {
            right_variables();
            let mut p = PROCESS_MITIGATION_REDIRECTION_TRUST_POLICY::default();
            p.Anonymous.Flags = 1; // EnforceRedirectionTrust
            failed("harden: folder links", SetProcessMitigationPolicy(ProcessRedirectionTrustPolicy, (&raw const p).cast(), size_of_val(&p)));
        }
    }
}
fn failed(what: &'static str, r: Result<()>) { if let Err(e) = r { crate::log::note(what, e.code().0 as i64) } }

/// The only two things that are ever started as administrator, both roles of our own program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AsAdmin { Install, Uninstall }
/// Shows Windows' administrator prompt and waits for the end, 10 minutes at most: call it from a worker, never from a window thread.
/// Gives the exit code. None: refused, not finished, or somebody is being asked already.
pub fn run_as_admin(what: AsAdmin) -> Option<i32> {
    unsafe {
        // Should Windows give the new copy no administrator rights either, it must not ask again, and so on without an end.
        let _asking = Claim::take(w!(r"Local\MacButWindows.asking"))?;
        let _com = Com::start();
        let (exe, held) = hold_own_exe().ok()?; // so the user is asked about this program, and no other can take its place meanwhile
        let (exe, folder) = (wide_path(&exe), system_folder());
        let mut x = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: match what { AsAdmin::Install => w!("--install"), AsAdmin::Uninstall => w!("--uninstall") },
            lpDirectory: PCWSTR(folder.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let started = ShellExecuteExW(&mut x);
        drop(held); // the new copy may have to rename the file
        started.ok()?;
        if x.hProcess.is_invalid() { return None }
        let p = own(x.hProcess);
        let mut code = 0;
        (WaitForSingleObject(raw(&p), 600_000) == WAIT_OBJECT_0 && GetExitCodeProcess(raw(&p), &mut code).is_ok()).then_some(code as i32)
    }
}
/// A plain message in front of the other windows. Waits until the user has closed it.
pub fn message(text: &str) { unsafe { MessageBoxW(None, PCWSTR(wide(text).as_ptr()), w!("MacButWindows"), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND) }; }

/// COM for the current thread, for as long as this lives. Does no harm where it is running already.
pub(crate) struct Com { started: bool }
impl Com { pub(crate) fn start() -> Com { Com { started: unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() } } }
impl Drop for Com { fn drop(&mut self) { if self.started { unsafe { CoUninitialize() } } } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use windows::Win32::System::Diagnostics::Debug::GetErrorMode;

    // Other roles of this test program. `cargo test` skips them.
    const ROLE: &str = "MBW_TEST_ROLE";
    fn child(exe: &Path, role: &str) -> Command {
        let mut c = Command::new(exe);
        c.args(["--ignored", "--exact", "launch::tests::role"]).env(ROLE, role).creation_flags(CREATE_NO_WINDOW.0);
        c
    }
    /// A folder next to the test program: children find it without being told.
    fn folder(name: &str) -> PathBuf { own_exe().parent().unwrap().join(format!("mbw-launch-{name}")) }
    fn wait_for(mut f: impl FnMut() -> bool) -> bool { let end = Instant::now() + Duration::from_secs(10); while Instant::now() < end { if f() { return true } std::thread::sleep(Duration::from_millis(20)) } false }

    #[test] #[ignore = "started by the other tests"] fn role() {
        let through_link = || fs::read_to_string(folder("links").join("link").join("f.txt"));
        match std::env::var(ROLE).as_deref() {
            Ok("moved") => assert!(wait_for(|| own_exe().file_name().unwrap() == "moved.exe")),
            Ok("planted") => {
                let d = own_exe().parent().unwrap().to_owned();
                assert!(hold_own_exe().is_ok()); fs::write(d.join("running"), "").unwrap();
                assert!(wait_for(|| d.join("go").exists()));
                assert_eq!(fs::read_to_string(own_exe()).unwrap(), "planted"); // the path is fooled
                assert!(hold_own_exe().is_err());
            }
            Ok("helper") => { harden_process(false); assert_eq!(through_link().unwrap(), "hello"); assert!(unsafe { GetErrorMode() } & (SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX).0 != 0) }
            Ok("trusted") => {
                harden_process(true);
                assert_eq!(through_link().unwrap_err().raw_os_error(), Some(448));
                // What the engine starts has Explorer as its parent and must not inherit this.
                let c = spawn(&DesktopUser::find().unwrap(), "--ignored --exact launch::tests::started_by_explorer").unwrap();
                assert!(wait_for(|| !c.is_alive()));
                assert_eq!(fs::read_to_string(folder("links").join("answer")).unwrap(), "hello");
            }
            Ok("wrong folder") => {
                let is = |name: &str, want: &Path| std::env::var_os(name).unwrap().eq_ignore_ascii_case(want); let wrong = Path::new(r"C:\wrong"); assert!(FOLDERS.iter().all(|v| is(v, wrong)));
                harden_process(false); assert!(FOLDERS.iter().all(|v| is(v, wrong)), "a helper leaves the user's variables alone");
                harden_process(true); let right = known_folder(&FOLDERID_Windows).unwrap(); let drive = right.to_str().unwrap()[..2].to_string(); assert!(is(FOLDERS[0], &right) && is(FOLDERS[1], &right) && is(FOLDERS[2], Path::new(&drive)));
            }
            _ => {}
        }
    }
    const FOLDERS: [&str; 3] = ["SystemRoot", "windir", "SystemDrive"];
    /// A program with normal rights has set these for all programs that start later.
    #[test] fn windows_folder_does_not_come_from_a_variable() {
        let o = child(&own_exe(), "wrong folder").envs(FOLDERS.map(|v| (v, r"C:\wrong"))).output().unwrap(); let said = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&o.stderr));
    }
    #[test] #[ignore = "started by the other tests"] fn started_by_explorer() {
        harden_process(false);
        if let Ok(s) = fs::read_to_string(folder("links").join("link").join("f.txt")) { fs::write(folder("links").join("answer"), s).unwrap() }
    }
    #[test] #[ignore = "started by the other tests"] fn sleeps() { std::thread::sleep(Duration::from_secs(30)) }

    #[test] fn finds_the_user() {
        let u = DesktopUser::find().unwrap();
        assert!(u.sid.starts_with("S-1-"));
        assert_eq!(Some(&u.sid), token_of(unsafe { GetCurrentProcess() }, TOKEN_QUERY).and_then(|t| sid(&t)).as_ref());
        assert!(u.roaming.is_dir() && u.local.is_dir() && u.roaming != u.local);
        assert_eq!(known_folder(&FOLDERID_LocalAppData), Some(u.local)); assert!(known_folder(&FOLDERID_System).unwrap().join("rundll32.exe").is_file()); assert_eq!(known_folder(&GUID::zeroed()), None);
    }
    #[test] fn acts_as_the_user_only_inside() {
        let borrowed = || { let mut t = HANDLE::default(); unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut t) }.is_ok_and(|()| { drop(own(t)); true }) };
        let u = DesktopUser::find().unwrap();
        let file = std::env::temp_dir().join(format!("mbw-as-user-{}", std::process::id()));
        assert!(!borrowed());
        assert!(u.as_user(|| fs::write(&file, "x").is_ok() && borrowed()).unwrap());
        assert!(!borrowed());
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| u.as_user(|| -> () { std::panic::resume_unwind(Box::new(())) }))).is_err());
        assert!(!borrowed());
        fs::remove_file(file).unwrap();
    }
    #[test] fn a_helper_belongs_to_explorer() {
        let u = DesktopUser::find().unwrap();
        let c = spawn(&u, "--ignored --exact launch::tests::sleeps").unwrap();
        let mut explorer = 0; unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut explorer)) };
        assert!(processes(|p| p.th32ProcessID == c.pid && p.th32ParentProcessID == explorer));
        assert!(c.is_alive() && !is_higher(c.pid));
        let token = token_of(raw(&c.process), TOKEN_QUERY).unwrap();
        assert_eq!(token_fact::<TOKEN_ELEVATION>(&token, TokenElevation).unwrap().TokenIsElevated, 0);
        // It may change its own token, also after an administrator has made that one.
        let change = || token_of(raw(&c.process), TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_PRIVILEGES).is_some(); assert!(change());
        let rules = |text: PCWSTR| unsafe { let (t, mut all) = (token_of(raw(&c.process), TOKEN_ACCESS_MASK(WRITE_DAC.0)).unwrap(), PSECURITY_DESCRIPTOR::default()); ConvertStringSecurityDescriptorToSecurityDescriptorW(text, SDDL_REVISION_1, &mut all, None).unwrap(); SetKernelObjectSecurity(raw(&t), DACL_SECURITY_INFORMATION, all).unwrap(); LocalFree(Some(HLOCAL(all.0))); };
        rules(w!("D:(A;;0xf01ff;;;BA)(A;;0xf01ff;;;SY)(A;;CCDCLCSWRPRC;;;AU)(A;;WO;;;AU)")); assert_eq!(change(), is_elevated()); give_token(&c.process, &u.sid).unwrap(); assert!(change());
        c.kill(); assert!(wait_for(|| !c.is_alive())); c.kill();
        let other = DesktopUser { sid: "S-1-5-18".into(), ..u };
        assert!(spawn(&other, "--list").is_err());
    }
    #[test] fn links_made_by_the_user() {
        let d = folder("links"); let _ = fs::remove_dir(d.join("link")); let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("real")).unwrap(); fs::write(d.join("real").join("f.txt"), "hello").unwrap();
        assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(d.join("link")).arg(d.join("real")).creation_flags(CREATE_NO_WINDOW.0).output().unwrap().status.success());
        for role in ["helper", "trusted"] {
            let o = child(&own_exe(), role).output().unwrap();
            assert!(o.status.success(), "{role}: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        }
        fs::remove_dir(d.join("link")).unwrap(); fs::remove_dir_all(&d).unwrap();
    }
    #[test] fn own_path_follows_a_rename() {
        assert_eq!(fs::canonicalize(own_exe()).unwrap(), fs::canonicalize(std::env::current_exe().unwrap()).unwrap());
        let d = std::env::temp_dir().join(format!("mbw-moved-{}", std::process::id())); fs::create_dir_all(&d).unwrap();
        fs::copy(own_exe(), d.join("first.exe")).unwrap();
        let mut c = child(&d.join("first.exe"), "moved").stdout(std::process::Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(wait_for(|| fs::rename(d.join("first.exe"), d.join("moved.exe")).is_ok()), "a program that has just started may be held by Windows or a virus scanner");
        assert!(c.wait().unwrap().success());
        fs::remove_dir_all(&d).unwrap();
    }
    #[test] fn own_file_is_known_whatever_its_name() {
        let is_own = |p: &Path| is_own_image(&hold(p).unwrap());
        let d = folder("image"); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap();
        fs::copy(own_exe(), d.join("copy.exe")).unwrap(); fs::hard_link(own_exe(), d.join("link.exe")).unwrap();
        assert!(is_own(&own_exe()) && is_own(&d.join("link.exe")) && !is_own(&d.join("copy.exe")));
        // Another program that happens to be running is not ours either.
        let mut c = child(&d.join("copy.exe"), "moved").stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(!is_own(&d.join("copy.exe")));
        let _ = c.kill(); c.wait().unwrap(); fs::remove_dir_all(&d).unwrap();
        let (path, _held) = hold_own_exe().unwrap(); assert_eq!(path, own_exe());
        assert!(child(&own_exe(), "").output().unwrap().status.success(), "it can still be started");
    }
    /// The program gets a second name, loses the first, and another file is put in its place.
    #[test] fn a_planted_program_is_not_ours() {
        let d = folder("planted"); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap();
        fs::copy(own_exe(), d.join("first.exe")).unwrap(); fs::hard_link(d.join("first.exe"), d.join("second.exe")).unwrap();
        let mut c = child(&d.join("first.exe"), "planted").stdout(std::process::Stdio::null()).spawn().unwrap();
        assert!(wait_for(|| d.join("running").exists()));
        fs::remove_file(d.join("first.exe")).unwrap(); fs::write(d.join("first.exe"), "planted").unwrap(); fs::write(d.join("go"), "").unwrap();
        assert!(c.wait().unwrap().success()); fs::remove_dir_all(&d).unwrap();
    }
    #[test] fn a_held_file_stays_as_it_is() {
        let d = std::env::temp_dir().join(format!("mbw-held-{}", std::process::id())); fs::create_dir_all(d.join("in")).unwrap();
        let (own, evil) = (d.join("in").join("own.exe"), d.join("evil.exe")); fs::write(&own, "good").unwrap(); fs::write(&evil, "evil").unwrap();
        let held = hold(&own).unwrap();
        assert!(fs::rename(&evil, &own).is_err() && fs::rename(&own, d.join("x.exe")).is_err() && fs::remove_file(&own).is_err());
        assert!(fs::rename(d.join("in"), d.join("out")).is_err() && File::options().write(true).open(&own).is_err());
        drop(held); fs::remove_dir_all(&d).unwrap();
    }
    #[test] fn rights_of_others() {
        assert!(!is_higher(std::process::id()));
        for pid in [0, 4, u32::MAX] { assert!(is_higher(pid), "{pid}"); }
    }
    #[test] fn processes_and_mutexes() {
        assert!(processes(|p| own_exe().file_name().unwrap().eq_ignore_ascii_case(exe_file(p))));
        assert!(!processes(|p| exe_file(p) == "no such program.exe"));
        let _ = peek_runs();
        let name = wide(&format!(r"Local\mbw-test-{}", std::process::id())); let name = PCWSTR(name.as_ptr());
        assert!(!mutex_exists(name));
        let first = Claim::take(name); assert!(first.is_some() && mutex_exists(name)); assert!(Claim::take(name).is_none(), "taken");
        assert!(mutex_exists(name), "asking in vain takes nothing away"); drop(first); assert!(!mutex_exists(name)); assert!(Claim::take(name).is_some());
    }
}
