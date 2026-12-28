//! Which USB drives and discs can be ejected. This file only asks Windows: it opens no file on a drive and changes nothing.
#![allow(unsafe_code)]
use crate::pc::{Target, Unit};
use mbw_win::wide;
use std::collections::HashSet;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, EnumPageFilesW};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::core::{BOOL, GUID, PCWSTR, w};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Stick, Disk, /** In a card reader, which stays connected. */ Card, /** With several drives inside: a music player, a phone, a camera. */ Device, Disc }
/// One entry of the list: everything that is ejected together.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Drive {
    /// Its name in Windows' device tree. It can contain a serial number, so it is never shown and never logged.
    pub id: String,
    pub kind: Kind,
    pub name: String,
    /// "E:, F:", or nothing: Windows gives no letter to a drive that it cannot read.
    pub letters: String,
    pub bytes: u64,
    pub target: Target,
    /// The USB device it is a part of.
    pub usb: Option<String>,
}
impl Drive {
    /// The other one is ejected together with this one: some sticks also pretend to be a CD drive.
    pub fn takes_along(&self, other: &Drive) -> bool { matches!(self.target, Target::Device(_)) && self.usb.is_some() && self.usb == other.usb }
}

/// Cards and discs that were ejected while this window is open. Some drives keep them inside; they must not be used again by looking at them.
pub type Ejected = HashSet<String>;

/// Sticks, disks and cards. None if Windows does not say what it needs itself: then nothing may be offered.
pub fn usb(ejected: &mut Ejected) -> Option<Vec<Drive>> {
    let paths = present(&GUID_DEVINTERFACE_DISK)?;
    forget_unplugged(ejected, &paths);
    let mut disks: Vec<Disk> = paths.iter().filter_map(|path| Disk::read(path, false, ejected)).collect();
    disks.extend(present(&HIDDEN_DISK)?.iter().filter_map(|path| Disk::read(path, true, ejected)));
    if disks.is_empty() { return Some(vec![]) }
    let needed = needed()?;
    let volumes = volumes(false, |on| disks.iter().any(|d| d.bytes.is_some() && !needed.contains(&d.number) && on.contains(&Place::Disk(d.number))));
    Some(usb_drives(&disks, &volumes, &needed))
}
/// Discs in optical drives, inside or outside the PC. Asking can take long while a disc starts to turn.
pub fn discs(ejected: &mut Ejected) -> Option<Vec<Drive>> {
    let paths = present(&GUID_DEVINTERFACE_CDROM)?;
    forget_unplugged(ejected, &paths);
    let drives: Vec<Optical> = paths.iter().filter_map(|path| Optical::read(path, ejected)).collect();
    if drives.is_empty() { return Some(vec![]) }
    let volumes = volumes(true, |on| drives.iter().any(|d| on.contains(&Place::Optical(d.number))));
    Some(drives.into_iter().filter_map(|d| disc(d, &volumes)).collect())
}
/// Still connected, or still with its disc or card in it, although it is not offered any more.
pub fn is_there(d: &Drive) -> bool {
    match &d.target {
        Target::Device(id) => { let (id, mut node) = (wide(id), 0); unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_NO_SUCH_DEVNODE } }
        Target::Medium(units) => units.iter().filter_map(|u| u.volumes.first()).any(|v| open(v.trim_end_matches('\\')).is_some_and(|f| is_ready(&f))),
    }
}

// ---- What the answers mean. No Windows calls here ----

/// A step on the way from a disk up to the PC. `stays`: Windows does not expect that somebody unplugs it.
struct Node { id: String, stays: bool }
#[derive(Clone, PartialEq, Eq, Debug)]
struct Usb { id: String, stays: bool, /** One of several functions of a device, such as the card slot of a printer. */ part: bool }
/// Only disks that are connected by USB. `bytes`: None if there is no card in it. `spared`: belongs to a storage pool, which Windows shows as another disk,
/// or cannot be asked, so that nobody knows whether Windows needs it.
struct Disk { number: u32, id: String, usb: Usb, removable: bool, bytes: Option<u64>, name: String, spared: bool }
struct Optical { number: u32, id: String, usb: Option<Usb>, bytes: u64 }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place { Disk(u32), Optical(u32) }
struct Volume { path: String, on: Vec<Place>, letters: Vec<String>, label: String }

/// The chain starts at the drive's parent. A drive that only software pretends to be does not hang on the PC's hardware.
fn is_real(chain: &[Node]) -> bool { chain.iter().any(|n| ["PCI\\", "ACPI\\"].iter().any(|bus| starts(&n.id, bus))) }
/// The device that has the plug.
fn usb_of(chain: &[Node]) -> Option<Usb> {
    if !is_real(chain) { return None }
    let first = chain.iter().position(|n| starts(&n.id, "USB\\"))?;
    let is_part = |n: &Node| n.id.to_uppercase().contains("&MI_");
    let device = chain[first..].iter().find(|n| !is_part(n)).filter(|n| starts(&n.id, "USB\\"))?;
    Some(Usb { id: device.id.clone(), stays: device.stays, part: is_part(&chain[first]) })
}
fn starts(s: &str, with: &str) -> bool { s.get(..with.len()).is_some_and(|s| s.eq_ignore_ascii_case(with)) }

/// `needed`: the disks Windows runs from.
fn usb_drives(disks: &[Disk], volumes: &[Volume], needed: &[u32]) -> Vec<Drive> {
    let mut found: Vec<Drive> = vec![];
    for d in disks {
        let usb = &d.usb;
        let all: Vec<&Disk> = disks.iter().filter(|o| o.usb.id == usb.id).collect();
        // One disk that Windows needs protects the whole device: they lose their power together.
        if all.iter().any(|o| o.spared || needed.contains(&o.number)) { continue }
        let make = |disks: &[&Disk], id: &str, kind, target| {
            let v: Vec<&Volume> = volumes.iter().filter(|v| disks.iter().any(|d| v.on.contains(&Place::Disk(d.number)))).collect();
            Drive { id: id.into(), kind, name: name(&v, &d.name, "USB drive"), letters: letters(&v), bytes: disks.iter().filter_map(|d| d.bytes).sum(), target, usb: Some(usb.id.clone()) }
        };
        let unit = |d: &&Disk| Unit { id: d.id.clone(), volumes: volumes.iter().filter(|v| v.on.contains(&Place::Disk(d.number))).map(|v| v.path.clone()).collect() };
        let is_new = all.iter().any(|o| o.bytes.is_some()) && !found.iter().any(|f| f.id == usb.id);
        match kind(&all) {
            Kind::Card => if d.bytes.is_some() { found.push(make(&[d], &d.id, Kind::Card, Target::Medium(vec![unit(&d)]))) },
            Kind::Device => if is_new { found.push(make(&all, &usb.id, Kind::Device, Target::Medium(all.iter().filter(|o| o.bytes.is_some()).map(unit).collect()))) },
            kind => if is_new && !usb.stays { found.push(make(&all, &usb.id, kind, Target::Device(usb.id.clone()))) },
        }
    }
    found.retain(|f| !matches!(&f.target, Target::Medium(units) if units.iter().all(|u| u.volumes.is_empty()))); // nothing to eject it with
    found
}
/// Windows does not tell a card reader from other USB devices. Ejecting a reader itself would switch it off until it is plugged in again, and a built-in
/// one until the next restart. So of a reader only the card is ejected. A device with several drives whose names do not help can be a reader, or
/// a player that is unplugged as a whole. So everything in it is ejected together, and the device itself stays on: that is right for both.
fn kind(all: &[&Disk]) -> Kind {
    let says_so = |d: &&Disk| d.name.split(|c: char| !c.is_alphanumeric()).any(|w| ["card", "cardreader", "reader", "sd", "sdhc", "sdxc", "microsd", "mmc", "cf"].iter().any(|r| w.eq_ignore_ascii_case(r)));
    if !all.iter().all(|d| d.removable) { return Kind::Disk }
    if all.iter().any(says_so) || all.iter().any(|d| d.usb.stays || d.usb.part) { return Kind::Card }
    if all.len() > 1 { Kind::Device } else { Kind::Stick }
}
fn disc(d: Optical, volumes: &[Volume]) -> Option<Drive> {
    let v: Vec<&Volume> = volumes.iter().filter(|v| v.on.contains(&Place::Optical(d.number))).collect();
    if v.is_empty() { return None }
    let target = Target::Medium(vec![Unit { id: d.id.clone(), volumes: v.iter().map(|v| v.path.clone()).collect() }]);
    Some(Drive { name: name(&v, "", "Disc"), letters: letters(&v), kind: Kind::Disc, bytes: d.bytes, target, usb: d.usb.map(|u| u.id), id: d.id })
}
/// Plugged in again, it is a new drive, whatever was ejected before. `paths`: what is connected.
fn forget_unplugged(ejected: &mut Ejected, paths: &[String]) { if !ejected.is_empty() { let here: Ejected = paths.iter().filter_map(|p| instance_id(p)).collect(); ejected.retain(|id| here.contains(id)) } }
/// The names the user has given, else the one of the maker.
fn name(volumes: &[&Volume], maker: &str, else_: &str) -> String {
    let mut given: Vec<&str> = volumes.iter().map(|v| v.label.trim()).filter(|l| !l.is_empty()).collect();
    given.dedup();
    let maker = maker.trim().trim_end_matches(" USB Device").trim();
    if !given.is_empty() { given.join(", ") } else if !maker.is_empty() { maker.into() } else { else_.into() }
}
fn letters(volumes: &[&Volume]) -> String {
    let mut l: Vec<&str> = volumes.iter().flat_map(|v| &v.letters).map(String::as_str).collect();
    l.sort_unstable();
    l.join(", ")
}
/// "E:\" becomes "E:". A volume can also hang in a folder of another one; that is no letter.
fn only_letters(paths: Vec<String>) -> Vec<String> { paths.into_iter().filter(|p| p.len() == 3 && p.ends_with(":\\")).map(|p| p[..2].to_uppercase()).collect() }
/// As printed on the drive, and as a Mac counts: 1 GB is 1000 MB.
pub fn size(bytes: u64) -> String {
    let (mut n, mut unit) = (bytes as f64, 0);
    while n >= 999.5 && unit < 5 { n /= 1000.; unit += 1 }
    let unit = ["bytes", "KB", "MB", "GB", "TB", "PB"][unit];
    let short = format!("{n:.1}");
    if n < 9.95 && !short.ends_with(".0") { format!("{short} {unit}") } else { format!("{n:.0} {unit}") }
}

// ---- Asking Windows ----

/// `GUID_DEVINTERFACE_HIDDEN_DISK` in Microsoft's `winioctl.h`; the crate does not have it.
const HIDDEN_DISK: GUID = GUID::from_u128(0x7fccc86c_228a_40ad_8a58_f590af7bfdce);

impl Disk {
    /// None: it is gone, or not connected by USB. Internal disks are not even opened.
    fn read(path: &str, spared: bool, ejected: &mut Ejected) -> Option<Disk> {
        let id = instance_id(path)?;
        let node = node(&id)?;
        let usb = usb_of(&parents(node))?;
        let name = text(node, CM_DRP_FRIENDLYNAME);
        let mut answers = || {
            let f = open(path)?;
            let Place::Disk(number) = place(&f)? else { return None };
            let removable = is_removable(&ask(&f, IOCTL_STORAGE_QUERY_PROPERTY, &DESCRIPTOR)?)?;
            let bytes = if removable && !has_medium(&f, &id, ejected) { None } else { Some(length(&f)).filter(|b| *b > 0 || !removable) };
            Some((number, removable, bytes))
        };
        // It must not just be left out: another disk in the same box would then be offered, and take this one along.
        Some(match answers() {
            Some((number, removable, bytes)) => Disk { number, id, usb, removable, bytes, name, spared },
            None => Disk { number: u32::MAX, id, usb, removable: false, bytes: None, name, spared: true },
        })
    }
}
impl Optical {
    /// None: no disc in it, or not a real drive. Opened disc images look like optical drives too.
    fn read(path: &str, ejected: &mut Ejected) -> Option<Optical> {
        let id = instance_id(path)?;
        let chain = parents(node(&id)?);
        if !is_real(&chain) { return None }
        let f = open(path)?;
        let Place::Optical(number) = place(&f)? else { return None };
        if is_virtual(&ask(&f, IOCTL_STORAGE_QUERY_PROPERTY, &DESCRIPTOR)?)? || !has_medium(&f, &id, ejected) { return None }
        Some(Optical { number, usb: usb_of(&chain), bytes: length(&f), id })
    }
}

/// The present devices of this kind, as paths that can be opened.
fn present(kind: &GUID) -> Option<Vec<String>> {
    for _ in 0..3 { // the list can grow between the two calls
        let mut len = 0;
        let mut list;
        let r = unsafe {
            if CM_Get_Device_Interface_List_SizeW(&mut len, kind, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS { return None }
            list = vec![0u16; len as usize];
            CM_Get_Device_Interface_ListW(kind, PCWSTR::null(), &mut list, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        };
        match r { CR_SUCCESS => return Some(strings(&list)), CR_BUFFER_SMALL => {} _ => return None }
    }
    None
}
/// Splits a list in which every text ends with a zero.
fn strings(list: &[u16]) -> Vec<String> { list.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect() }
/// `\\?\USBSTOR#Disk&Ven_X#1234&0#{53f5...}` becomes `USBSTOR\Disk&Ven_X\1234&0`.
fn instance_id(path: &str) -> Option<String> { Some(path.strip_prefix(r"\\?\")?.rsplit_once("#{")?.0.replace('#', r"\")) }
fn node(id: &str) -> Option<u32> {
    let (id, mut node) = (wide(id), 0);
    (unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(node)
}
fn parents(mut node: u32) -> Vec<Node> {
    let mut chain = vec![];
    for _ in 0..32 { // no PC is that deep
        let mut id = [0u16; MAX_DEVICE_ID_LEN as usize + 1];
        unsafe { if CM_Get_Parent(&mut node, node, 0) != CR_SUCCESS || CM_Get_Device_IDW(node, &mut id, 0) != CR_SUCCESS { break } }
        let mut policy = [0u8; 4];
        let known = property(node, CM_DRP_REMOVAL_POLICY, &mut policy);
        chain.push(Node { id: strings(&id).into_iter().next().unwrap_or_default(), stays: known && u32::from_le_bytes(policy) == CM_REMOVAL_POLICY_EXPECT_NO_REMOVAL.0 });
    }
    chain
}
fn property(node: u32, what: u32, to: &mut [u8]) -> bool {
    let mut n = to.len() as u32;
    unsafe { CM_Get_DevNode_Registry_PropertyW(node, what, None, Some(to.as_mut_ptr().cast()), &mut n, 0) == CR_SUCCESS }
}
fn text(node: u32, what: u32) -> String {
    let mut b = [0u8; 1024];
    if !property(node, what, &mut b) { return String::new() }
    let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    strings(&units).into_iter().next().unwrap_or_default()
}

/// For questions only: with no access rights at all, nothing can be read from the drive or written to it.
fn open(path: &str) -> Option<File> { File::options().access_mode(0).open(path).ok() }
/// `STORAGE_PROPERTY_QUERY` for `StorageDeviceProperty`: all zero.
const DESCRIPTOR: [u8; 12] = [0; 12];
fn ask(f: &File, what: u32, with: &[u8]) -> Option<Vec<u8>> {
    let mut b = [0u64; 128]; // eight at a time, because the answers contain such numbers
    let mut n = 0;
    unsafe { DeviceIoControl(HANDLE(f.as_raw_handle()), what, Some(with.as_ptr().cast()), with.len() as u32, Some(b.as_mut_ptr().cast()), size_of_val(&b) as u32, Some(&mut n), None) }.ok()?;
    Some(b.iter().flat_map(|b| b.to_le_bytes()).take(n as usize).collect())
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> { Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?)) }
/// `STORAGE_DEVICE_DESCRIPTOR`: `RemovableMedia`, and `BusType` for drives that are not in or at this PC.
fn is_removable(descriptor: &[u8]) -> Option<bool> { Some(*descriptor.get(10)? != 0) }
fn is_virtual(descriptor: &[u8]) -> Option<bool> { Some([BusTypeiScsi, BusTypeVirtual, BusTypeFileBackedVirtual, BusTypeSpaces].iter().any(|b| Some(b.0 as u32) == u32_at(descriptor, 28))) }
/// Asks the drive itself. One that was ejected here counts as empty until its disc or card has really been taken out.
fn has_medium(f: &File, id: &str, ejected: &mut Ejected) -> bool {
    let is_in = is_ready(f);
    if !is_in { ejected.remove(id); }
    is_in && !ejected.contains(id)
}
/// There is a disc or a card in it, and it can be used.
fn is_ready(f: &File) -> bool { ask(f, IOCTL_STORAGE_CHECK_VERIFY2, &[]).is_some() }
/// `DiskSize` in `DISK_GEOMETRY_EX`. 0 if the drive does not say.
fn length(f: &File) -> u64 { ask(f, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[]).and_then(|b| Some(u64::from_le_bytes(b.get(24..32)?.try_into().ok()?))).unwrap_or(0) }
/// `STORAGE_DEVICE_NUMBER`
fn place(f: &File) -> Option<Place> {
    let b = ask(f, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[])?;
    match FILE_DEVICE_TYPE(u32_at(&b, 0)?) { FILE_DEVICE_DISK => Some(Place::Disk(u32_at(&b, 4)?)), FILE_DEVICE_CD_ROM => Some(Place::Optical(u32_at(&b, 4)?)), _ => None }
}
/// A volume can lie on several disks.
fn places(volume: &File) -> Vec<Place> {
    match ask(volume, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[]) { Some(b) => extents(&b).into_iter().map(Place::Disk).collect(), None => place(volume).into_iter().collect() }
}
/// The disk numbers in `VOLUME_DISK_EXTENTS`.
fn extents(b: &[u8]) -> Vec<u32> { (0..u32_at(b, 0).unwrap_or(0) as usize).map_while(|i| u32_at(b, 8 + 24 * i)).collect() }

/// The volumes on the drives that `wanted` accepts: only discs, or everything except discs. Volumes of the other sort are not even opened, so that
/// the two workers cannot hold up each other's drives.
fn volumes(discs: bool, wanted: impl Fn(&[Place]) -> bool) -> Vec<Volume> {
    let mut found = vec![];
    let mut path = [0u16; 64]; // `\\?\Volume{...}\` has 49 characters
    let Ok(search) = (unsafe { FindFirstVolumeW(&mut path) }) else { return found };
    loop {
        let name = strings(&path).into_iter().next().unwrap_or_default();
        if is_disc(&device_of(&name)) == discs {
            let on = open(name.trim_end_matches('\\')).map(|f| places(&f)).unwrap_or_default();
            if wanted(&on) { found.push(Volume { letters: only_letters(mounted_at(&name)), label: label(&name), on, path: name }) }
        }
        path = [0; 64];
        if unsafe { FindNextVolumeW(search, &mut path) }.is_err() { break }
    }
    let _ = unsafe { FindVolumeClose(search) };
    found
}
/// The name of the device behind `\\?\Volume{...}\`, such as `\Device\HarddiskVolume3`. It comes from a list of Windows; the drive is not asked.
fn device_of(volume: &str) -> String {
    let (volume, mut b) = (wide(volume.trim_start_matches(r"\\?\").trim_end_matches('\\')), [0u16; 261]);
    let n = unsafe { QueryDosDeviceW(PCWSTR(volume.as_ptr()), Some(&mut b)) } as usize;
    strings(b.get(..n).unwrap_or_default()).into_iter().next().unwrap_or_default()
}
fn is_disc(device: &str) -> bool { starts(device, r"\Device\CdRom") }
fn mounted_at(volume: &str) -> Vec<String> {
    let (volume, mut n) = (wide(volume), 0);
    let mut b = vec![0u16; 1024];
    match unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(volume.as_ptr()), Some(&mut b), &mut n) } { Ok(()) => strings(&b), Err(_) => vec![] }
}
/// Empty as well if the volume is locked by BitLocker or Windows cannot read it, like a disk from a Mac.
fn label(volume: &str) -> String {
    let (volume, mut b) = (wide(volume), [0u16; MAX_LABEL]);
    match unsafe { GetVolumeInformationW(PCWSTR(volume.as_ptr()), Some(&mut b), None, None, None, None) } { Ok(()) => strings(&b).into_iter().next().unwrap_or_default(), Err(_) => String::new() }
}
const MAX_LABEL: usize = 261;

/// The disks with Windows, with its page files and with the files it starts from. None if that is not certain.
fn needed() -> Option<Vec<u32>> {
    let mut b = [0u16; 261];
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut b)) } as usize;
    let windows = String::from_utf16(b.get(..n)?).ok()?;
    let mut all = disks_of(&volume_of(&windows)?)?;
    for file in page_files()? { all.extend(disks_of(&volume_of(&file)?)?) }
    // Windows has started already, so without this one nothing breaks at once. That is why it may be missing.
    if let Some(start) = started_from() { all.extend(disks_of(&volume_of(&start)?).unwrap_or_default()) }
    Some(all)
}
fn disks_of(volume: &str) -> Option<Vec<u32>> {
    let disks: Vec<u32> = places(&open(volume)?).into_iter().filter_map(|p| match p { Place::Disk(n) => Some(n), Place::Optical(_) => None }).collect();
    (!disks.is_empty()).then_some(disks)
}
/// The volume of a file, as a path that can be opened. Windows writes such a file in one of three ways:
/// `C:\pagefile.sys`, `\Device\HarddiskVolume3\pagefile.sys` (as documented), or with `\??\` in front of a letter or a volume.
fn volume_of(path: &str) -> Option<String> {
    let start = |s: &str| s.split('\\').next().filter(|p| !p.is_empty()).map(String::from);
    if let Some(rest) = path.strip_prefix(r"\Device\") { return Some(format!(r"\\?\GLOBALROOT\Device\{}", start(rest)?)) }
    let volume = start(path.strip_prefix(r"\??\").unwrap_or(path))?;
    let is_letter = volume.len() == 2 && volume.ends_with(':') && volume.starts_with(|c: char| c.is_ascii_alphabetic());
    if is_letter || starts(&volume, "Volume{") { Some(format!(r"\\?\{volume}")) } else { None }
}
fn page_files() -> Option<Vec<String>> {
    unsafe extern "system" fn each(all: *mut core::ffi::c_void, _: *mut ENUM_PAGE_FILE_INFORMATION, name: PCWSTR) -> BOOL {
        let all = unsafe { &mut *all.cast::<Vec<String>>() };
        all.push(unsafe { name.to_string() }.unwrap_or_default()); // an empty name is refused by `volume_of`
        true.into()
    }
    let mut all: Vec<String> = vec![];
    unsafe { EnumPageFilesW(Some(each), (&raw mut all).cast()) }.ok()?;
    Some(all)
}
fn started_from() -> Option<String> {
    let mut b = [0u16; 261];
    let mut n = size_of_val(&b) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!(r"SYSTEM\Setup"), w!("SystemPartition"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut n)) };
    if r == ERROR_SUCCESS { strings(&b).into_iter().next() } else { None }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn drive(id: &str, kind: Kind, name: &str, letters: &str, gb: u64) -> Drive {
        let target = if matches!(kind, Kind::Stick | Kind::Disk) { Target::Device(id.into()) } else { Target::Medium(vec![unit(id, &format!("volume of {id}"))]) };
        Drive { id: id.into(), kind, name: name.into(), letters: letters.into(), bytes: gb * 1_000_000_000, target, usb: matches!(kind, Kind::Stick | Kind::Disk | Kind::Device).then(|| id.into()) }
    }
    fn unit(id: &str, volume: &str) -> Unit { Unit { id: id.into(), volumes: vec![volume.into()] } }
    /// A disc or card drive inside the USB device `usb`.
    pub fn inside(d: Drive, usb: &str) -> Drive { Drive { usb: Some(usb.into()), ..d } }

    fn chain(ids: &[&str]) -> Vec<Node> { ids.iter().map(|id| Node { stays: id.starts_with('!'), id: id.trim_start_matches('!').into() }).collect() }
    const STICK: [&str; 6] = [r"USB\VID_0001&PID_0002\1234", r"USB\ROOT_HUB30\5&1", r"PCI\VEN_1022&DEV_1\3&1", r"PCI\VEN_1022&DEV_2\3&2", r"ACPI\PNP0A08\0", r"HTREE\ROOT\0"];
    fn usb(id: &str) -> Usb { Usb { id: id.into(), stays: false, part: false } }
    fn disk(number: u32, usb: Usb, removable: bool, gb: Option<u64>) -> Disk { Disk { number, id: format!("disk {number}"), usb, removable, bytes: gb.map(|b| b * 1_000_000_000), name: "Maker Model USB Device".into(), spared: false } }
    fn volume(on: &[Place], letter: &str, label: &str) -> Volume { Volume { path: format!("volume {letter}"), on: on.into(), letters: only_letters(vec![format!("{letter}:\\")]), label: label.into() } }
    fn on(n: u32) -> Vec<Place> { vec![Place::Disk(n)] }
    fn list(disks: &[Disk], volumes: &[Volume], needed: &[u32]) -> Vec<(Kind, String, String, u64)> { usb_drives(disks, volumes, needed).into_iter().map(|d| (d.kind, d.name, d.letters, d.bytes / 1_000_000_000)).collect() }

    #[test] fn which_device_has_the_plug() {
        assert_eq!(usb_of(&chain(&STICK)), Some(usb(STICK[0])));
        // A fast disk, which Windows treats like a SCSI disk; behind a hub; one function of several; built in.
        let hub = [&[r"usb\vid_0001&pid_0002\9", r"USB\VID_0005&PID_0006\hub"], &STICK[1..]].concat(); assert_eq!(usb_of(&chain(&hub)).unwrap().id, r"usb\vid_0001&pid_0002\9", "never the hub");
        let part = [&[r"USB\VID_0001&PID_0002&MI_01\7&1&0001"], &STICK[..]].concat(); assert_eq!(usb_of(&chain(&part)), Some(Usb { part: true, ..usb(STICK[0]) }), "the printer, not its card slot");
        assert!(usb_of(&chain(&[r"!USB\VID_0001&PID_0002\1", r"PCI\X\1"])).unwrap().stays);
    }
    #[test] fn internal_and_virtual_disks_have_no_plug() {
        assert_eq!(usb_of(&chain(&[r"PCI\VEN_144D&DEV_A80A\4", r"PCI\VEN_1022\3", r"ACPI\PNP0A08\0", r"HTREE\ROOT\0"])), None); assert_eq!(usb_of(&[]), None);
        assert_eq!(usb_of(&chain(&[r"ROOT\VDRVROOT\0000", r"HTREE\ROOT\0"])), None); assert_eq!(usb_of(&chain(&[r"USB\VID_1\1", r"USB\ROOT_HUB30\1", r"ROOT\USBIP\0", r"HTREE\ROOT\0"])), None, "a USB port that only software pretends");
        assert!(!is_real(&chain(&[r"ROOT\VHDMP\0", r"HTREE\ROOT\0"]))); assert!(!starts("ü", "USB\\")); assert!(!starts("US", "USB\\"));
    }
    #[test] fn one_device_is_one_entry() {
        let volumes = [volume(&on(2), "F", "WORK"), volume(&on(1), "E", "PHOTOS"), volume(&on(1), "G", ""), volume(&on(0), "C", "Windows")];
        assert_eq!(list(&[disk(1, usb("a"), true, Some(64))], &volumes, &[0]), [(Kind::Stick, "PHOTOS".into(), "E:, G:".into(), 64)]);
        let both = [disk(1, usb("a"), false, Some(1000)), disk(2, usb("a"), false, Some(500)), disk(3, usb("b"), true, Some(8))];
        assert_eq!(list(&both, &volumes, &[0]), [(Kind::Disk, "WORK, PHOTOS".into(), "E:, F:, G:".into(), 1500), (Kind::Stick, "Maker Model".into(), String::new(), 8)]);
        assert_eq!(usb_drives(&both, &volumes, &[0])[0].target, Target::Device("a".into())); assert_eq!(list(&[], &volumes, &[]), []);
        assert_eq!(list(&[disk(5, usb("c"), false, None)], &volumes, &[]), [], "Windows cannot even say how big it is");
    }
    #[test] fn never_a_disk_that_windows_needs() {
        let volumes = [volume(&on(1), "E", "DATA")]; let two = || [disk(1, usb("a"), false, Some(1000)), disk(2, usb("a"), false, Some(500))];
        for needed in [1, 2] { assert_eq!(list(&two(), &volumes, &[0, needed]), [], "both are in one box"); } assert_eq!(list(&two(), &volumes, &[0]).len(), 1);
        let mut pool = two(); pool[1].spared = true; assert_eq!(list(&pool, &volumes, &[0]), [], "a storage pool, or a disk that does not answer");
        assert_eq!(list(&[disk(1, Usb { stays: true, ..usb("a") }, false, Some(1000))], &volumes, &[0]), [], "built in");
        let card = disk(1, Usb { part: true, ..usb("a") }, true, Some(32)); assert_eq!(list(&[card], &volumes, &[1]), []);
    }
    #[test] fn a_card_is_ejected_but_not_its_reader() {
        let volumes = [volume(&on(2), "F", "CAMERA")]; let mut slots = [disk(1, usb("r"), true, None), disk(2, usb("r"), true, Some(32)), disk(3, usb("r"), true, None)]; slots[0].name = "Generic- SD/MMC USB Device".into();
        let l = usb_drives(&slots, &volumes, &[0]); assert_eq!(l.len(), 1, "empty slots are left out"); assert_eq!((l[0].kind, &l[0].id[..], &l[0].target), (Kind::Card, "disk 2", &Target::Medium(vec![unit("disk 2", "volume F")])));
        for name in ["Generic- SD/MMC USB Device", "Mass Card Reader", "Multi-Card"] { let d = Disk { name: name.into(), ..disk(2, usb("r"), true, Some(32)) }; assert_eq!(list(&[d], &volumes, &[])[0].0, Kind::Card, "{name}"); }
        for name in ["SanDisk Ultra USB Device", "Kingston DataTraveler", "Msft Stick"] { let d = Disk { name: name.into(), ..disk(2, usb("r"), true, Some(32)) }; assert_eq!(list(&[d], &volumes, &[])[0].0, Kind::Stick, "{name}"); }
        for u in [Usb { stays: true, ..usb("r") }, Usb { part: true, ..usb("r") }] { assert_eq!(list(&[disk(2, u, true, Some(32))], &volumes, &[])[0].0, Kind::Card) }
        assert_eq!(list(&[disk(2, usb("r"), true, None)], &volumes, &[]), [], "a reader without a card"); assert_eq!(list(&[disk(9, Usb { part: true, ..usb("r") }, true, Some(1))], &volumes, &[]), [], "no volume to eject it with");
    }
    #[test] fn a_player_with_two_drives_is_one_entry() {
        let volumes = [volume(&on(1), "E", "WALKMAN"), volume(&on(2), "F", "MUSIC"), volume(&on(2), "G", "")]; let two = |memory, card| [disk(1, usb("w"), true, memory), disk(2, usb("w"), true, card)];
        let l = usb_drives(&two(Some(16), Some(64)), &volumes, &[0]); assert_eq!(l.len(), 1); assert_eq!((l[0].kind, &l[0].id[..], &l[0].name[..], &l[0].letters[..], l[0].bytes), (Kind::Device, "w", "WALKMAN, MUSIC", "E:, F:, G:", 80_000_000_000));
        assert_eq!(l[0].target, Target::Medium(vec![unit("disk 1", "volume E"), Unit { id: "disk 2".into(), volumes: vec!["volume F".into(), "volume G".into()] }]), "nothing in it stays mounted");
        // Only what is there: a slot without a card, or a card that Windows gives no volume.
        let l = usb_drives(&two(Some(16), None), &volumes, &[0]); assert_eq!((l.len(), l[0].kind, &l[0].target), (1, Kind::Device, &Target::Medium(vec![unit("disk 1", "volume E")]))); assert_eq!(list(&two(None, None), &volumes, &[0]), []); assert_eq!(list(&two(Some(16), Some(64)), &[], &[0]), [], "nothing to eject it with");
        for needed in [1, 2] { assert_eq!(list(&two(Some(16), Some(64)), &volumes, &[needed]), []) } let mut one = two(Some(16), Some(64)); one[1].spared = true; assert_eq!(list(&one, &volumes, &[]), [], "a drive in it does not answer");
        // One of the names says that it is a reader; and memory that is not removable makes it a disk, which is ejected as a device.
        let mut reader = two(Some(16), Some(64)); reader[0].name = "Generic- SD/MMC USB Device".into(); assert_eq!(usb_drives(&reader, &volumes, &[0]).iter().map(|d| (d.kind, &d.id[..])).collect::<Vec<_>>(), [(Kind::Card, "disk 1"), (Kind::Card, "disk 2")]);
        let mut mixed = two(Some(16), Some(64)); mixed[0].removable = false; let l = usb_drives(&mixed, &volumes, &[0]); assert_eq!((l.len(), l[0].kind, &l[0].target), (1, Kind::Disk, &Target::Device("w".into())));
    }
    #[test] fn plugged_in_again_it_is_a_new_drive() {
        let mut e: Ejected = [r"USBSTOR\A\1", r"USBSTOR\A\2"].map(String::from).into(); let path = |id: &str| format!(r"\\?\USBSTOR#A#{id}#{{53f56307}}");
        forget_unplugged(&mut e, &[path("1"), path("2"), path("3")]); assert_eq!(e.len(), 2, "still connected"); forget_unplugged(&mut e, &[path("2")]); assert_eq!(e.into_iter().collect::<Vec<_>>(), [r"USBSTOR\A\2"]);
    }
    #[test] fn discs_are_ejected_and_the_drive_stays() {
        let o = |number, usb| Optical { number, id: "cd".into(), usb, bytes: 700_000_000 }; let volumes = [volume(&on(1), "E", "STICK"), volume(&[Place::Optical(1)], "D", "MUSIC"), volume(&[Place::Optical(2)], "H", " ")];
        let d = disc(o(1, None), &volumes).unwrap(); assert_eq!((d.kind, &d.name[..], &d.letters[..], size(d.bytes)), (Kind::Disc, "MUSIC", "D:", "700 MB".into())); assert_eq!(d.target, Target::Medium(vec![unit("cd", "volume D")]));
        assert_eq!(disc(o(2, None), &volumes).unwrap().name, "Disc"); assert!(disc(o(3, None), &volumes).is_none());
        let stick = usb_drives(&[disk(1, usb("a"), true, Some(8))], &volumes, &[]).remove(0); assert!(stick.takes_along(&disc(o(1, Some(usb("a"))), &volumes).unwrap())); assert!(!stick.takes_along(&d) && !d.takes_along(&d)); assert!(!stick.takes_along(&disc(o(1, Some(usb("b"))), &volumes).unwrap()));
    }
    #[test] fn sizes() { for (n, s) in [(0, "0 bytes"), (999, "999 bytes"), (7_800_000_000, "7.8 GB"), (8_004_000_000, "8 GB"), (64_023_257_088, "64 GB"), (999_700_000_000, "1 TB"), (1_500_301_910_016, "1.5 TB"), (2_000_398_934_016, "2 TB"), (9_960_000_000, "10 GB"), (u64::MAX, "18447 PB")] { assert_eq!(size(n), s) } }

    #[test] fn answers_of_windows() {
        let mut b = vec![0u8; 40]; b[10] = 1; b[28] = 7; assert_eq!((is_removable(&b), is_virtual(&b)), (Some(true), Some(false))); for v in [9, 14, 15, 16] { b[28] = v; assert_eq!(is_virtual(&b), Some(true)) } assert_eq!((is_removable(&[0; 5]), is_virtual(&[0; 30])), (None, Some(false)));
        let two = [2u64, 3, 0, 0, 1 << 32 | 5, 0, 0].iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>(); assert_eq!(extents(&two), [3, 5]); assert_eq!(extents(&two[..30]), [3], "cut off"); assert_eq!(extents(&[255, 255, 255, 255]), Vec::<u32>::new()); assert_eq!(extents(&[]), Vec::<u32>::new());
        assert_eq!(instance_id(r"\\?\USBSTOR#Disk&Ven_X&Prod_Y#1234&0#{53f56307-b6bf-11d0-94f2-00a0c91efb8b}").unwrap(), r"USBSTOR\Disk&Ven_X&Prod_Y\1234&0"); assert_eq!(instance_id("x"), None);
        assert_eq!(volume_of(r"\Device\HarddiskVolume3\pagefile.sys").unwrap(), r"\\?\GLOBALROOT\Device\HarddiskVolume3"); assert_eq!(volume_of(r"\Device\HarddiskVolume1").unwrap(), r"\\?\GLOBALROOT\Device\HarddiskVolume1"); assert_eq!(volume_of(r"C:\pagefile.sys").unwrap(), r"\\?\C:"); assert_eq!(volume_of(r"\??\D:\pagefile.sys").unwrap(), r"\\?\D:"); assert_eq!(volume_of(r"\??\Volume{1-2}\pagefile.sys").unwrap(), r"\\?\Volume{1-2}");
        for bad in ["", r"\Device\", r"\??\", "pagefile.sys", r"\\server\share\pagefile.sys", r"1:\x"] { assert_eq!(volume_of(bad), None, "{bad}") }
        assert_eq!(only_letters(vec![r"e:\".into(), r"C:\mnt\usb\".into(), "ü:\\".into()]), ["E:"]);
    }

    // ---- This PC. Only questions, and no names in the output ----

    #[test] fn this_pc_knows_what_it_needs() {
        let needed = needed().unwrap(); assert!(!needed.is_empty()); assert!(page_files().unwrap().iter().all(|f| disks_of(&volume_of(f).unwrap()).is_some())); assert!(disks_of(r"\\.\GLOBALROOT\Device\NoSuchVolume").is_none());
        // The volume with Windows is found by the same way as the volume of a stick would be.
        let v = volumes(false, |on| on.iter().any(|p| matches!(p, Place::Disk(n) if needed.contains(n)))); let windows = v.iter().find(|v| v.letters.iter().any(|l| std::path::Path::new(&format!(r"{l}\Windows")).is_dir())); assert!(windows.is_some_and(|v| v.path.starts_with(r"\\?\Volume{")));
        assert!(volumes(false, |_| false).is_empty());
        // Each worker opens only its own drives.
        assert!(device_of(&v[0].path).starts_with(r"\Device\HarddiskVolume")); assert_eq!(device_of(r"\\?\Volume{no such volume}\"), ""); assert!(is_disc(r"\Device\CdRom0") && !is_disc(r"\Device\HarddiskVolume3") && !is_disc(""));
        assert!(volumes(false, |_| true).iter().flat_map(|v| &v.on).all(|p| matches!(p, Place::Disk(_)))); assert!(volumes(true, |_| true).iter().flat_map(|v| &v.on).all(|p| matches!(p, Place::Optical(_))));
        // Whether something is still connected: the hardware next to the disk with Windows, and that disk's volume, stand for a drive.
        let there = |target| is_there(&Drive { target, ..drive("", Kind::Stick, "", "", 0) }); let disk = present(&GUID_DEVINTERFACE_DISK).unwrap().iter().find_map(|p| instance_id(p)).unwrap();
        assert!(there(Target::Device(disk)) && !there(Target::Device(r"USB\VID_0000&PID_0000\NOT_THERE".into()))); assert!(there(Target::Medium(vec![unit("", &v[0].path)])) && !there(Target::Medium(vec![unit("", r"\\?\Volume{no such volume}\")])));
    }
    /// The path from a disk to its hardware is read the same way for every disk, so an internal one shows that it works.
    #[test] fn the_disk_with_windows_is_real_and_never_offered() {
        let needed = needed().unwrap(); let mut found = 0;
        for path in present(&GUID_DEVINTERFACE_DISK).unwrap() {
            let (node, f) = (node(&instance_id(&path).unwrap()).unwrap(), open(&path).unwrap()); let Some(Place::Disk(n)) = place(&f) else { panic!("a disk without a number") };
            if !needed.contains(&n) { continue }
            found += 1; let chain = parents(node); assert!(is_real(&chain) && chain.last().unwrap().id.starts_with("HTREE")); assert!(length(&f) > 10_000_000_000); assert!(!text(node, CM_DRP_FRIENDLYNAME).is_empty()); assert_eq!(is_removable(&ask(&f, IOCTL_STORAGE_QUERY_PROPERTY, &DESCRIPTOR).unwrap()), Some(false));
            assert!(Disk::read(&path, false, &mut Ejected::new()).is_none_or(|d| d.usb.id.starts_with("USB")));
        }
        assert!(found > 0);
        let t = std::time::Instant::now(); let (u, d) = (super::usb(&mut Ejected::new()).unwrap(), discs(&mut Ejected::new()).unwrap()); println!("{} USB drives and {} discs in {:?}", u.len(), d.len(), t.elapsed());
        for d in u.iter().chain(&d) { assert!(!d.letters.contains("C:") && !d.name.is_empty()); }
    }
}
