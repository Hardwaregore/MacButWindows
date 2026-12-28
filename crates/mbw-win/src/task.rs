//! What an installation leaves in Windows: the task that starts the app at sign-in, the Start menu entry, the entry in the list of installed apps.
use crate::launch::{Com, known_folder, raw, sid_text, wide_path};
use crate::wide;
use std::marker::PhantomData;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile};
use windows::Win32::System::Registry::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{FOLDERID_CommonPrograms, FOLDERID_ProgramFiles, IShellLinkW, ShellLink};
use windows::core::{BSTR, Error, Interface, PCWSTR, Result, w};

const FOLDER: &str = "MacButWindows";
const TASK: &str = "Start";
const ARGUMENT: &str = "--task";
const UNINSTALL: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MacButWindows");
/// Administrators, the system, TrustedInstaller.
const TRUSTED_OWNERS: [&str; 3] = ["S-1-5-32-544", "S-1-5-18", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"];

// ---- The task

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskState { Missing, Ready, /** Points to another program or was changed. */ Foreign }

/// COM must be initialised on the calling thread, or is started for the time of the call. `register` and `remove` need administrator rights.
pub fn register(exe: &Path, user_sid: &str) -> Result<()> {
    validate(exe, user_sid)?;
    // A task or folder made by somebody else would stay theirs, with the right to change it. So we always begin with new ones.
    remove()?;
    let s = Scheduler::connect()?;
    let rules = rules(user_sid);
    unsafe {
        let folder = match s.root.CreateFolder(&BSTR::from(FOLDER), &VARIANT::from(rules.as_str())) {
            Ok(f) => f,
            // It still holds tasks that are not ours. Ours carries its own rules in any case.
            Err(_) => { let f = s.root.GetFolder(&BSTR::from(FOLDER))?; f.SetSecurityDescriptor(&BSTR::from(&rules), 0)?; f }
        };
        put(&folder, TASK, &xml(exe, user_sid)?, TASK_CREATE, &rules)
    }
}
/// Fine if there is none.
pub fn remove() -> Result<()> {
    let s = Scheduler::connect()?;
    let missing_is_fine = |r: Result<()>| match r { Err(e) if is_missing(&e) => Ok(()), r => r };
    unsafe {
        missing_is_fine(s.root.GetFolder(&BSTR::from(FOLDER)).and_then(|f| f.DeleteTask(&BSTR::from(TASK), 0)))?;
        let _ = s.root.DeleteFolder(&BSTR::from(FOLDER), 0); // refused while it holds something else
    }
    Ok(())
}
pub fn state(exe: &Path) -> TaskState {
    let look = || -> Result<bool> { unsafe {
        let s = Scheduler::connect()?;
        let t = s.task()?;
        Ok(t.Enabled()?.as_bool() && is_ours(&t.Definition()?, exe)?)
    } };
    match look() { Ok(true) => TaskState::Ready, Err(e) if is_missing(&e) => TaskState::Missing, _ => TaskState::Foreign }
}
pub fn run_now() -> Result<()> { unsafe { Scheduler::connect()?.task()?.Run(&VARIANT::default()).map(drop) } }
/// Registers nothing: asks Windows whether the XML is valid. Used by a test.
pub fn validate(exe: &Path, user_sid: &str) -> Result<()> { put(&Scheduler::connect()?.root, "MacButWindows", &xml(exe, user_sid)?, TASK_VALIDATE_ONLY, &rules(user_sid)) }

struct Scheduler { root: ITaskFolder, service: ITaskService, _com: Com } // fields are dropped in this order: COM must go last
impl Scheduler {
    fn connect() -> Result<Scheduler> {
        let com = Com::start();
        unsafe {
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            Ok(Scheduler { root: service.GetFolder(&BSTR::from("\\"))?, service, _com: com })
        }
    }
    unsafe fn task(&self) -> Result<Task<'_>> { unsafe { Ok(Task { task: self.service.GetFolder(&BSTR::from(format!("\\{FOLDER}")))?.GetTask(&BSTR::from(TASK))?, _of: PhantomData }) } }
}
/// Lives no longer than its `Scheduler`: that ends COM on this thread, and Windows may then unload the code behind the task. Using it after that ended the engine.
struct Task<'a> { task: IRegisteredTask, _of: PhantomData<&'a Scheduler> }
/// Does nothing itself. Only with it does the compiler also refuse a task that is released after its `Scheduler`.
impl Drop for Task<'_> { fn drop(&mut self) {} }
impl std::ops::Deref for Task<'_> { type Target = IRegisteredTask; fn deref(&self) -> &IRegisteredTask { &self.task } }
fn put(folder: &ITaskFolder, name: &str, xml: &str, how: TASK_CREATION, rules: &str) -> Result<()> {
    let none = VARIANT::default();
    match unsafe { folder.RegisterTask(&BSTR::from(name), &BSTR::from(xml), how.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &VARIANT::from(rules)) } {
        Err(e) if e.code().is_err() => Err(e),
        _ => Ok(()), // a check alone gives no task back, which the binding reports as an error with the code for success
    }
}
fn is_missing(e: &Error) -> bool { [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].iter().any(|x| *e == (*x).into()) }
/// The user may see and start the task, but not change it.
fn rules(user_sid: &str) -> String { format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;{user_sid})") }

fn is_ours(d: &ITaskDefinition, exe: &Path) -> Result<bool> {
    unsafe {
        let (triggers, actions, principal, settings) = (d.Triggers()?, d.Actions()?, d.Principal()?, d.Settings()?);
        let (mut n, mut m) = (0, 0);
        triggers.Count(&mut n)?;
        actions.Count(&mut m)?;
        if (n, m) != (1, 1) { return Ok(false) }
        let (trigger, action) = (triggers.get_Item(1)?, actions.get_Item(1)?);
        let (mut at, mut on) = (TASK_TRIGGER_TYPE2::default(), VARIANT_BOOL::default());
        trigger.Type(&mut at)?;
        trigger.Enabled(&mut on)?;
        let mut what = TASK_ACTION_TYPE::default();
        action.Type(&mut what)?;
        if at != TASK_TRIGGER_LOGON || !on.as_bool() || what != TASK_ACTION_EXEC { return Ok(false) }
        let (action, mut path, mut args) = (action.cast::<IExecAction>()?, BSTR::new(), BSTR::new());
        action.Path(&mut path)?;
        action.Arguments(&mut args)?;
        let (mut level, mut logon) = (TASK_RUNLEVEL_TYPE::default(), TASK_LOGON_TYPE::default());
        principal.RunLevel(&mut level)?;
        principal.LogonType(&mut logon)?;
        let (mut priority, mut limit) = (0, BSTR::new());
        settings.Priority(&mut priority)?;
        settings.ExecutionTimeLimit(&mut limit)?;
        Ok(path.to_string().to_lowercase() == exe.to_string_lossy().to_lowercase() && args == ARGUMENT
            && level == TASK_RUNLEVEL_HIGHEST && logon == TASK_LOGON_INTERACTIVE_TOKEN && priority == 4 && limit == "PT0S")
    }
}
fn xml(exe: &Path, user_sid: &str) -> Result<String> {
    // Windows replaces %names% and $(names) in the command by values that the user's programs can choose.
    let exe = exe.to_str().filter(|e| !e.contains(['%', '$'])).ok_or(Error::from(ERROR_BAD_PATHNAME))?;
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    // Parallel: after three crashes the old guard is still there with its message box, and starting the app again must work. `launch::Claim` prevents two copies.
    Ok(format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts MacButWindows at sign-in with administrator rights.</Description><URI>\{FOLDER}\{TASK}</URI></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user_sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user_sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate><StartWhenAvailable>false</StartWhenAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled><Hidden>false</Hidden>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>{ARGUMENT}</Arguments></Exec></Actions>
</Task>
"#))
}

// ---- The rest of the installation

/// `Program Files\MacButWindows`. It need not exist yet.
pub fn install_folder() -> Option<PathBuf> { Some(known_folder(&FOLDERID_ProgramFiles)?.join(FOLDER)) }
/// Our entry in the Start menu of all users, where only administrators can write.
pub fn start_menu_entry() -> Option<PathBuf> { Some(known_folder(&FOLDERID_CommonPrograms)?.join("MacButWindows.lnk")) }

/// A real folder that belongs to Administrators, the system or TrustedInstaller. In any other, normal programs could replace what we put there.
pub fn is_safe_folder(dir: &Path) -> bool {
    let look = || -> Option<bool> {
        let f = std::fs::OpenOptions::new().access_mode((READ_CONTROL | FILE_READ_ATTRIBUTES).0).custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0).open(dir).ok()?;
        let a = f.metadata().ok()?.file_attributes();
        let real = a & FILE_ATTRIBUTE_DIRECTORY.0 != 0 && a & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0;
        Some(real && TRUSTED_OWNERS.contains(&owner(&f.into())?.as_str()))
    };
    look() == Some(true)
}
fn owner(file: &OwnedHandle) -> Option<String> {
    unsafe {
        let (mut who, mut all) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
        GetSecurityInfo(raw(file), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut who), None, None, None, Some(&mut all)).ok().ok()?;
        let r = sid_text(who);
        LocalFree(Some(HLOCAL(all.0)));
        r
    }
}
/// For our own program while it is still running, and for its folder. Windows removes a folder only if it is empty by then. Needs administrator rights.
pub fn delete_at_restart(path: &Path) -> Result<()> { unsafe { MoveFileExW(PCWSTR(wide_path(path).as_ptr()), None, MOVEFILE_DELAY_UNTIL_REBOOT) } }

pub fn add_shortcut(link: &Path, exe: &Path) -> Result<()> {
    let _com = Com::start();
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(PCWSTR(wide_path(exe).as_ptr()))?;
        l.SetDescription(w!("Mac keyboard shortcuts for Windows"))?;
        l.cast::<IPersistFile>()?.Save(PCWSTR(wide_path(link).as_ptr()), true)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Value { Text(String), Number(u32) }
fn list_entry(exe: &Path, bytes: u64) -> Vec<(&'static str, Value)> {
    let path = exe.display();
    let text = |s: String| Value::Text(s);
    vec![
        ("DisplayName", text(FOLDER.into())), ("DisplayVersion", text(env!("CARGO_PKG_VERSION").into())), ("DisplayIcon", text(format!("{path},0"))),
        ("UninstallString", text(format!("\"{path}\" --uninstall"))), ("EstimatedSize", Value::Number((bytes / 1024) as u32)),
        ("NoModify", Value::Number(1)), ("NoRepair", Value::Number(1)),
    ]
}
/// Windows' list of installed apps. Needs administrator rights.
pub fn add_to_app_list(exe: &Path) -> Result<()> {
    let size = std::fs::metadata(exe).map_or(0, |m| m.len());
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(HKEY_LOCAL_MACHINE, UNINSTALL, None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut key, None).ok()?;
        let r = list_entry(exe, size).into_iter().try_for_each(|(name, v)| {
            let (kind, bytes) = match v { Value::Text(t) => (REG_SZ, wide(&t).iter().flat_map(|c| c.to_le_bytes()).collect()), Value::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()) };
            RegSetValueExW(key, PCWSTR(wide(name).as_ptr()), None, kind, Some(&bytes)).ok()
        });
        let _ = RegCloseKey(key);
        r
    }
}
/// Fine if there is no entry.
pub fn remove_from_app_list() -> Result<()> { match unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, UNINSTALL) } { ERROR_FILE_NOT_FOUND => Ok(()), r => r.ok() } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    const EXE: &str = r"C:\Program Files\MacButWindows\MacButWindows.exe";
    fn sid() -> String { crate::launch::DesktopUser::find().unwrap().sid }
    fn check(xml: &str, rules: &str) -> Result<()> { put(&Scheduler::connect()?.root, "MacButWindows", xml, TASK_VALIDATE_ONLY, rules) }

    #[test] fn windows_accepts_the_task() {
        validate(Path::new(EXE), &sid()).unwrap();
        validate(Path::new(r"C:\Tom & <Jerry\MacButWindows.exe"), &sid()).unwrap();
        // The check does notice mistakes.
        let good = xml(Path::new(EXE), &sid()).unwrap();
        assert!(check(&good, &rules(&sid())).is_ok()); assert!(good.contains(">Parallel<"), "or a guard that only shows its last message keeps a new one from starting");
        assert!(check(&good.replace("<Priority>4", "<Priorty>4"), &rules(&sid())).is_err());
        assert!(check(&good.replace("PT0S", "for ever"), &rules(&sid())).is_err());
        assert!(validate(Path::new(EXE), "S-1-nobody").is_err());
        for bad in [r"C:\%TEMP%\a.exe", r"C:\$(Arg0)\a.exe"] { assert!(validate(Path::new(bad), &sid()).is_err()); }
        assert_ne!(state(Path::new(r"C:\nowhere\a.exe")), TaskState::Ready);
    }
    #[test] fn changes_to_the_task_are_noticed() {
        let s = Scheduler::connect().unwrap();
        let ours = |xml: &str| unsafe { let d = s.service.NewTask(0).unwrap(); d.SetXmlText(&BSTR::from(xml)).unwrap(); is_ours(&d, Path::new(EXE)).unwrap() };
        let good = xml(Path::new(EXE), &sid()).unwrap();
        assert!(ours(&good));
        assert!(ours(&good.replace("Program Files", "PROGRAM FILES")));
        let exec = &good[good.find("<Exec>").unwrap()..good.find("</Actions>").unwrap()];
        for (from, to) in [
            ("MacButWindows.exe<", "Other.exe<"), ("--task", "--task --more"), ("HighestAvailable", "LeastPrivilege"), ("<LogonTrigger><Enabled>true", "<LogonTrigger><Enabled>false"),
            ("<Priority>4", "<Priority>7"), ("PT0S", "PT72H"), (exec, &format!("{exec}{exec}")), ("<Triggers>", "<Triggers><BootTrigger/>"),
        ] {
            let changed = good.replace(from, to); assert_ne!(changed, good); assert!(!ours(&changed), "{to}");
        }
    }
    #[test] fn safe_folders() {
        let d = std::env::temp_dir().join(format!("mbw-safe-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let programs = known_folder(&FOLDERID_ProgramFiles).unwrap();
        assert!(is_safe_folder(&programs));
        assert!(!is_safe_folder(&d), "it belongs to the user");
        assert!(!is_safe_folder(&d.join("missing")));
        assert!(!is_safe_folder(&programs.join("desktop.ini")), "not a folder");
        let link = d.join("link");
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&programs).creation_flags(0x0800_0000).output().unwrap().status.success());
        assert!(!is_safe_folder(&link), "a link");
        std::fs::remove_dir(&link).unwrap(); std::fs::remove_dir(&d).unwrap();
        assert_eq!(install_folder().unwrap(), programs.join("MacButWindows"));
        let menu = start_menu_entry().unwrap(); assert!(menu.parent().unwrap().is_dir());
    }
    #[test] fn a_shortcut_leads_to_the_program() {
        let link = std::env::temp_dir().join(format!("mbw-{}.lnk", std::process::id()));
        let exe = crate::launch::own_exe();
        add_shortcut(&link, &exe).unwrap();
        let _com = Com::start();
        let mut b = [0u16; 520];
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            l.cast::<IPersistFile>().unwrap().Load(PCWSTR(wide_path(&link).as_ptr()), windows::Win32::System::Com::STGM_READ).unwrap();
            l.GetPath(&mut b, std::ptr::null_mut(), 0).unwrap();
        }
        let found = String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap()]);
        assert_eq!(found.to_lowercase(), exe.to_str().unwrap().to_lowercase());
        std::fs::remove_file(link).unwrap();
    }
    #[test] fn entry_in_the_app_list() {
        let e = list_entry(Path::new(EXE), 9 * 1024 * 1024);
        let get = |n: &str| e.iter().find(|(k, _)| *k == n).unwrap().1.clone();
        assert_eq!(get("UninstallString"), Value::Text(format!("\"{EXE}\" --uninstall")));
        assert_eq!(get("EstimatedSize"), Value::Number(9 * 1024));
        assert_eq!(get("DisplayName"), Value::Text("MacButWindows".into()));
    }
}
