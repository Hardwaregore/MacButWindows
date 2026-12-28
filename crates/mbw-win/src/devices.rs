//! Which keyboard is connected. Only reads what Windows knows about the present devices; no administrator rights needed.
use crate::wide;
use mbw_core::driver::Driver;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_KEYBOARD;
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, PCWSTR};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Keyboards {
    /// An Apple keyboard is connected by USB or Bluetooth, or we could not find out.
    pub apple: bool,
    /// The driver on it that changes the top row. What that means for the app depends on the settings: `driver::Integration` decides.
    pub driver: Driver,
}

/// Apple's vendor number as Windows writes it: by USB, by Bluetooth, and by Bluetooth on older keyboards that use their USB number there.
pub(crate) const APPLE: [&str; 3] = ["vid_05ac", "vid&0001004c", "vid&000205ac"];
/// `WUDFRd` is the host of user-mode drivers such as MagicFn.
pub(crate) const DRIVERS: [(&str, Driver); 4] = [("MagicKeyboard", Driver::MagicUtilities), ("KeyMagic2", Driver::KeyMagic2), ("AppleKeyboardFilter", Driver::Other), ("WUDFRd", Driver::Other)];

/// Took 0.4 ms here. Main thread, at start and after WM_DEVICECHANGE has been quiet for 500 ms: a driver that comes or goes restarts the keyboard.
pub fn look() -> Keyboards {
    match present_keyboards() {
        Some(paths) => judge(&paths, drivers_of),
        None => Keyboards { apple: true, driver: Driver::None },
    }
}

/// `drivers` tells which drivers handle the keyboard with this path.
fn judge(paths: &[String], drivers: impl Fn(&str) -> Vec<String>) -> Keyboards {
    let mut found = Keyboards::default();
    for path in paths {
        let lower = path.to_lowercase();
        if !APPLE.iter().any(|id| lower.contains(id)) { continue }
        found.apple = true;
        for d in drivers(path) { if let Some(known) = DRIVERS.iter().find(|k| k.0.eq_ignore_ascii_case(&d)) { found.driver = found.driver.max(known.1) } }
    }
    found
}

/// Keyboards only. A list of Bluetooth devices would be wrong: there the Apple keyboard counts as present while it is used by USB,
/// and an iPhone has the same vendor number.
fn present_keyboards() -> Option<Vec<String>> { present(&GUID_DEVINTERFACE_KEYBOARD) }
/// The paths of all present devices of this kind.
pub(crate) fn present(class: &GUID) -> Option<Vec<String>> {
    for _ in 0..3 { // the list can grow between the two calls
        let mut len = 0;
        let mut list;
        let r = unsafe {
            if CM_Get_Device_Interface_List_SizeW(&mut len, class, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS { return None }
            list = vec![0u16; len as usize];
            CM_Get_Device_Interface_ListW(class, PCWSTR::null(), &mut list, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        };
        match r { CR_SUCCESS => return Some(strings(&list)), CR_BUFFER_SMALL => {} _ => return None }
    }
    None
}
/// Splits a list in which every text ends with a zero.
pub(crate) fn strings(list: &[u16]) -> Vec<String> { list.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect() }

/// `\\?\HID#VID_05AC&PID_026C&MI_01&Col01#7&2c1&0&0000#{884b...}` becomes `HID\VID_05AC&PID_026C&MI_01&Col01\7&2c1&0&0000`.
pub(crate) fn instance_id(path: &str) -> Option<String> { Some(path.strip_prefix(r"\\?\")?.rsplit_once("#{")?.0.replace('#', r"\")) }

/// The drivers of the device that carries the keyboard: those that see its raw reports. Empty if Windows does not say.
pub(crate) fn drivers_of(path: &str) -> Vec<String> {
    let Some(id) = instance_id(path) else { return vec![] };
    let id = wide(&id);
    let (mut keyboard, mut carrier) = (0, 0);
    unsafe {
        if CM_Locate_DevNodeW(&mut keyboard, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS || CM_Get_Parent(&mut carrier, keyboard, 0) != CR_SUCCESS { return vec![] }
    }
    // The drivers that are at work now. After an installation or removal that waits for a restart, the entries below already name the future ones.
    let running = stack(carrier);
    if !running.is_empty() { return running }
    [CM_DRP_SERVICE, CM_DRP_LOWERFILTERS].iter().flat_map(|&what| {
        let mut text = [0u16; 1024];
        let mut bytes = size_of_val(&text) as u32;
        let r = unsafe { CM_Get_DevNode_Registry_PropertyW(carrier, what, None, Some(text.as_mut_ptr().cast()), &mut bytes, 0) };
        if r == CR_SUCCESS { strings(&text) } else { vec![] } // usually there are no filters
    }).collect()
}

// Not in the features of the `windows` crate that we use.
windows::core::link!("cfgmgr32.dll" "system" fn CM_Get_DevNode_PropertyW(node: u32, key: *const DEVPROPKEY, kind: *mut u32, buffer: *mut u8, bytes: *mut u32, flags: u32) -> CONFIGRET);
/// `DEVPKEY_Device_Stack`, a list of texts such as `\Driver\HidUsb`.
const STACK: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2), pid: 14 };
const TEXT_LIST: u32 = 0x2012;
fn stack(node: u32) -> Vec<String> {
    let (mut text, mut kind) = ([0u16; 1024], 0);
    let mut bytes = size_of_val(&text) as u32;
    let r = unsafe { CM_Get_DevNode_PropertyW(node, &STACK, &mut kind, text.as_mut_ptr().cast(), &mut bytes, 0) };
    if r != CR_SUCCESS || kind != TEXT_LIST { return vec![] }
    strings(&text).iter().map(|s| driver_name(s).to_string()).collect()
}
fn driver_name(path: &str) -> &str { path.rsplit('\\').next().unwrap_or(path) }

#[cfg(test)]
mod tests {
    use super::*;
    const USB: &str = r"\\?\HID#VID_05AC&PID_026C&MI_01&Col01#7&2c144b56&0&0000#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}";
    const BLUETOOTH: &str = r"\\?\HID#{00001124-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&026c&Col01#8&1&0&0000#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}";
    const OTHER: &str = r"\\?\HID#VID_0461&PID_4E04#7&1&0&0000#{884b96c3-56ef-11d1-bc8c-00a0c91405dd}";

    #[test] fn only_apple_keyboards_count() {
        let look = |paths: &[&str], drivers: &[&str]| {
            let k = judge(&paths.iter().map(|p| p.to_string()).collect::<Vec<_>>(), |p| { assert_ne!(p, OTHER); drivers.iter().map(|d| d.to_string()).collect() });
            (k.apple, k.driver)
        };
        assert_eq!(look(&[], &[]), (false, Driver::None));
        assert_eq!(look(&[OTHER], &["MagicKeyboard"]), (false, Driver::None));
        for apple in [USB, BLUETOOTH] {
            assert_eq!(look(&[OTHER, apple], &["HidUsb", "usbccgp"]), (true, Driver::None));
            assert_eq!(look(&[apple], &[]), (true, Driver::None));
            for (d, want) in [("KeyMagic2", Driver::KeyMagic2), ("keymagic2", Driver::KeyMagic2), ("MagicKeyboard", Driver::MagicUtilities), ("AppleKeyboardFilter", Driver::Other), ("WudfRd", Driver::Other), ("MagicMouse", Driver::None)] { assert_eq!(look(&[apple, OTHER], &["HidBth", d]), (true, want), "{d}") }
            assert_eq!(look(&[apple], &["MagicKeyboard", "HidBth", "KeyMagic2"]), (true, Driver::MagicUtilities), "it sees the keys whatever else is there");
        }
    }
    #[test] fn one_driver_is_enough_whichever_keyboard_has_it() {
        for with in [USB, BLUETOOTH] { for (name, driver) in DRIVERS { assert_eq!(judge(&[USB.into(), BLUETOOTH.into()], |p| vec![if p == with { name } else { "HidUsb" }.into()]).driver, driver) } }
    }
    #[test] fn paths_and_lists() {
        assert_eq!(instance_id(USB).unwrap(), r"HID\VID_05AC&PID_026C&MI_01&Col01\7&2c144b56&0&0000");
        assert_eq!(instance_id(BLUETOOTH).unwrap(), r"HID\{00001124-0000-1000-8000-00805f9b34fb}_VID&0001004c_PID&026c&Col01\8&1&0&0000");
        assert_eq!(instance_id("nonsense"), None); assert_eq!(instance_id(r"\\?\x"), None);
        assert_eq!([driver_name(r"\Driver\MagicKeyboard"), driver_name("x"), driver_name("")], ["MagicKeyboard", "x", ""]);
        assert_eq!(strings(&[0]), Vec::<String>::new()); assert_eq!(strings(&[97, 98, 0, 99, 0, 0, 0]), ["ab", "c"]);
    }
    /// Reads this PC's keyboards. Every one of them must have a carrier with a driver, or the path was taken apart wrongly.
    #[test] fn this_pc() {
        let t = std::time::Instant::now(); let k = look(); println!("{k:?} in {:?}", t.elapsed());
        let paths = present_keyboards().unwrap();
        for p in &paths { println!("{:?} {:?}", instance_id(p), drivers_of(p)) }
        assert!(paths.is_empty() || paths.iter().any(|p| !drivers_of(p).is_empty()));
        assert!(paths.iter().all(|p| !drivers_of(p).iter().any(|d| d.eq_ignore_ascii_case("kbdhid"))), "these are the drivers of the keyboard itself, not of its carrier");
        assert!(drivers_of(USB.replace("7&2c", "7&no").as_str()).is_empty(), "a keyboard that is gone");
    }
}
