//! Turns pictures, SVG and PDF pages into pixels in a separate low-rights process, so a broken file can only break that process.
#![allow(unsafe_code)]
use crate::agent::ql::pages::{MOST_BYTES, MOST_SIDE, Room, picture_size};
use mbw_win::gdi::Image;
use mbw_win::{launch, log, wide};
use resvg::{tiny_skia, usvg};
use std::ffi::c_void;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek};
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Data::Pdf::{PdfDocument, PdfPage};
use windows::Storage::Streams::IRandomAccessStream;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_COLOR_F;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{Common::*, IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Security::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Pdf::{IPdfRendererNative, PDF_RENDER_PARAMS};
use windows::Win32::System::WinRT::{BSOS_DEFAULT, CreateRandomAccessStreamOverStream};
use windows::Win32::UI::Shell::{FOLDERID_Fonts, FOLDERID_System, SHCreateMemStream};
use windows::core::{GUID, HRESULT, Interface, PCWSTR, PWSTR, Result as WinResult, s, w};

/// `Locked`: it needs a password, or another program does not let us read it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError { Unsupported, Damaged, Locked, TimedOut, /** Windows did not let us start the decoder. */ NotStarted }
#[derive(Debug)]
pub struct Decoded { pub image: Image, /** Size of the original in pixels. */ pub full: (u32, u32), /** An SVG. */ pub drawing: bool }
/// What we can draw, judged by the first bytes and the name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format { Picture, Pdf }
pub fn format(file: &Path) -> Option<Format> { open(file).ok().map(|(_, kind)| if kind == PDF { Format::Pdf } else { Format::Picture }) }

/// For each answer of a decoder.
const LIMIT: Duration = Duration::from_secs(10);
/// Pictures and SVG, in the size that `picture_size` gives. A PDF is `Unsupported` here.
/// Blocks for up to 10 s; call from a worker. `cancelled` is asked every 20 ms; the child is ended when it says true, and the answer is `TimedOut`.
pub fn decode(file: &Path, room: Room, cancelled: &dyn Fn() -> bool) -> Result<Decoded, DecodeError> {
    let (source, kind) = open(file)?;
    if kind == PDF { return Err(DecodeError::Unsupported) }
    run(&source, kind, room, LIMIT, cancelled)
}
fn open(file: &Path) -> Result<(File, &'static str), DecodeError> {
    let extension = file.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let mut source = File::open(file).map_err(|e| no_access(&e))?;
    let mut head = Vec::new();
    source.by_ref().take(4096).read_to_end(&mut head).map_err(|e| no_access(&e))?;
    source.rewind().map_err(|e| no_access(&e))?;
    Ok((source, kind(&head, &extension).ok_or(DecodeError::Unsupported)?))
}
fn no_access(e: &std::io::Error) -> DecodeError {
    let shared = [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION].iter().any(|c| e.raw_os_error() == Some(c.0 as i32));
    if shared || e.kind() == ErrorKind::PermissionDenied { DecodeError::Locked } else { DecodeError::Unsupported }
}

const PICTURE: &str = "picture";
const SVG: &str = "svg";
const PDF: &str = "pdf";
/// Which of our three ways to draw to try. The content decides, because names can be wrong; the name helps with the many kinds of camera files.
/// None: neither looks like something we can draw.
fn kind(head: &[u8], extension: &str) -> Option<&'static str> {
    let at = |from: usize, what: &[u8]| head.get(from..).is_some_and(|h| h.starts_with(what));
    let text = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head).trim_ascii_start();
    if at(0, b"%PDF-") { return Some(PDF) }
    let starts = [
        &b"\x89PNG"[..], b"\xFF\xD8\xFF", b"GIF8", b"II*\0", b"MM\0*", b"II+\0", b"MM\0+", b"II\xBC\x01", b"\0\0\x01\0", b"\0\0\x02\0", b"DDS ",
        b"\xFF\x0A", b"\0\0\0\x0CJXL ", b"FUJIFILMCCD-RAW", b"IIRO", b"IIRS", b"MMOR", b"IIU\0",
    ];
    // In HEIC, AVIF and Canon files the word "ftyp" is followed by a brand. Films begin in the same way, with other brands.
    let brand = at(4, b"ftyp").then(|| head.get(8..12)).flatten();
    let still = brand.is_some_and(|b| [&b"heic"[..], b"heix", b"heim", b"heis", b"hevc", b"mif1", b"msf1", b"avif", b"avis", b"crx "].contains(&b));
    // A real bitmap header has four zeros at 6; a text may begin with "BM" as well.
    let bitmap = at(0, b"BM") && at(6, &[0; 4]);
    if starts.iter().any(|s| at(0, s)) || still || bitmap || at(0, b"RIFF") && at(8, b"WEBP") { return Some(PICTURE) }
    if text.starts_with(b"<svg") || matches!(extension, "svg" | "svgz") { return Some(SVG) }
    if extension == "pdf" { return Some(PDF) }
    let pictures = "3fr arw avif bmp cr2 cr3 crw cur dcr dds dib dng erf gif heic heif hif ico jfif jpe jpeg jpg jxl jxr k25 kdc mef mos mrw nef nrw orf pef png ptx raf raw rw2 rwl sr2 srf srw tif tiff wdp webp x3f";
    pictures.split(' ').any(|p| p == extension).then_some(PICTURE)
}

// ---- The section both processes see: a header, then the pixels ----

/// Pictures: we write the first four, the child the rest. PDF: we write `page`, `w` and `h`, and the child answers in the same fields.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Header { room_w: u32, room_h: u32, dpi: u32, fixed: u32, page: u32, answer: u32, w: u32, h: u32, full_w: u32, full_h: u32, pages: u32 }
const PIXELS_AT: usize = 64;
const MOST_PIXEL_BYTES: usize = 256 << 20;
const MOST_PAGES: u32 = 10_000;
const DONE: u32 = 1;
const UNSUPPORTED: u32 = 2;
const DAMAGED: u32 = 3;
const LOCKED: u32 = 4;

fn bytes(w: u32, h: u32) -> Option<usize> { (w as usize).checked_mul(h as usize)?.checked_mul(4).filter(|n| (1..=MOST_PIXEL_BYTES).contains(n)) }
/// The most for one picture. A strip can be taller than the room.
fn picture_bytes(room_w: u32, room_h: u32) -> Option<usize> { bytes(room_w, room_h).map(|n| n.max(MOST_BYTES)) }
/// None: too big for one page of a PDF.
fn page_bytes(w: u32, h: u32) -> Option<usize> { bytes(w, h).filter(|n| *n <= MOST_BYTES && w.max(h) <= MOST_SIDE) }

fn verdict(answer: u32) -> Result<(), DecodeError> {
    match answer {
        DONE => Ok(()),
        UNSUPPORTED => Err(DecodeError::Unsupported),
        LOCKED => Err(DecodeError::Locked),
        _ => Err(DecodeError::Damaged), // 0 means that it crashed or ran out of memory
    }
}
/// What the child wrote is only a claim. Gives the number of bytes to read, if the picture has this size.
fn check(h: &Header, size: (u32, u32)) -> Result<usize, DecodeError> {
    verdict(h.answer)?;
    bytes(h.w, h.h).filter(|_| (h.w, h.h) == size).ok_or(DecodeError::Damaged)
}

fn own(h: HANDLE) -> OwnedHandle { unsafe { OwnedHandle::from_raw_handle(h.0) } }
fn raw(h: &impl AsRawHandle) -> HANDLE { HANDLE(h.as_raw_handle()) }

struct Mapped(MEMORY_MAPPED_VIEW_ADDRESS);
impl Mapped {
    /// A new section for so many bytes of pixels.
    fn section(pixels: usize) -> WinResult<(OwnedHandle, Mapped)> {
        let section = unsafe { own(CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, (PIXELS_AT + pixels) as u32, None)?) };
        let memory = Mapped::new(raw(&section))?;
        Ok((section, memory))
    }
    fn new(section: HANDLE) -> WinResult<Mapped> {
        let at = unsafe { MapViewOfFile(section, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0) };
        if at.Value.is_null() { Err(windows::core::Error::from_thread()) } else { Ok(Mapped(at)) }
    }
    fn header(&self) -> *mut Header { self.0.Value.cast() }
    fn pixels(&self) -> *mut u8 { unsafe { self.0.Value.cast::<u8>().add(PIXELS_AT) } }
    /// `n` items from the start of the pixels; the caller knows that they are there. Only through pointers, because the child may still write.
    fn copy<T: Copy + Default>(&self, n: usize) -> Vec<T> {
        let mut all = vec![T::default(); n];
        unsafe { std::ptr::copy_nonoverlapping(self.pixels().cast(), all.as_mut_ptr(), n) }
        all
    }
}
impl Drop for Mapped { fn drop(&mut self) { unsafe { let _ = UnmapViewOfFile(self.0); } } }

// ---- The parent ----

fn not_started(e: windows::core::Error) -> DecodeError { log::note("the decoder did not start", e.code().0 as i64); DecodeError::NotStarted }

/// One child for one picture. It has ended before we read.
fn run(file: &File, kind: &str, room: Room, limit: Duration, cancelled: &dyn Fn() -> bool) -> Result<Decoded, DecodeError> {
    if cancelled() { return Err(DecodeError::TimedOut) }
    let (w, h) = (room.w.max(0) as u32, room.h.max(0) as u32);
    let most = picture_bytes(w, h).ok_or(DecodeError::Unsupported)?;
    let start = || -> WinResult<(Mapped, Child)> {
        let (section, memory) = Mapped::section(most)?;
        unsafe { memory.header().write_volatile(Header { room_w: w, room_h: h, dpi: room.dpi, fixed: room.fixed as u32, ..Default::default() }) }
        Ok((memory, spawn(&[raw(file), raw(&section)], kind)?))
    };
    let (memory, child) = start().map_err(not_started)?;
    let since = Instant::now();
    while unsafe { WaitForSingleObject(raw(&child.process), 20) } == WAIT_TIMEOUT {
        if cancelled() || since.elapsed() >= limit { return Err(DecodeError::TimedOut) } // dropping `child` ends it
    }
    let h = unsafe { memory.header().read_volatile() };
    let (full, drawing) = ((h.full_w, h.full_h), kind == SVG);
    let size = check(&h, picture_size(full, drawing, room))?;
    if full.0 == 0 || full.1 == 0 { return Err(DecodeError::Damaged) }
    Ok(Decoded { image: Image { w: h.w, h: h.h, bgra: memory.copy(size) }, full, drawing })
}

/// One PDF, open in one decoder process until this is dropped. The file itself is closed again, so the user can rename or delete it.
/// `open` and `page` block for up to 10 s; see `decode`.
pub struct Reader { path: PathBuf, kind: &'static str, limit: Duration, child: Option<Session>, sizes: Vec<(f32, f32)>, /** Length and date of the file with these pages. */ version: Option<(u64, u64)> }
/// A child leaves after so many pages, because its memory may grow with every one.
const MOST_DRAWN: u32 = 1000;
impl Reader {
    pub fn open(file: &Path, cancelled: &dyn Fn() -> bool) -> Result<Reader, DecodeError> { Reader::with(file, PDF, LIMIT, cancelled) }
    fn with(file: &Path, kind: &'static str, limit: Duration, cancelled: &dyn Fn() -> bool) -> Result<Reader, DecodeError> {
        let mut reader = Reader { path: file.to_owned(), kind, limit, child: None, sizes: vec![], version: None };
        let (child, sizes) = reader.start(cancelled)?;
        (reader.child, reader.sizes) = (Some(child), sizes);
        Ok(reader)
    }
    /// Of every page, in 96ths of an inch. There is at least one, and at most 10,000.
    pub fn sizes(&self) -> &[(f32, f32)] { &self.sizes }
    /// `page` counts from 0. It is drawn in exactly this size, within `MOST_BYTES` and `MOST_SIDE`.
    pub fn page(&mut self, page: u32, w: u32, h: u32, cancelled: &dyn Fn() -> bool) -> Result<Image, DecodeError> {
        if page as usize >= self.sizes.len() || page_bytes(w, h).is_none() { return Err(DecodeError::Damaged) }
        let had_drawn = self.child.as_ref().is_some_and(|c| c.drawn > 0);
        match self.draw(page, w, h, cancelled) {
            // The pages before this one may be the reason. In a new child, only the page itself can be.
            Err(e) if had_drawn && e != DecodeError::TimedOut => self.draw(page, w, h, cancelled),
            result => result,
        }
    }
    /// In the child that is there, or in a new one. It stays only after a good answer.
    fn draw(&mut self, page: u32, w: u32, h: u32, cancelled: &dyn Fn() -> bool) -> Result<Image, DecodeError> {
        let mut child = match self.child.take() { Some(c) => c, None => self.start(cancelled)?.0 };
        let image = child.draw(page, w, h, self.limit, cancelled)?;
        if child.drawn < MOST_DRAWN { self.child = Some(child) }
        Ok(image)
    }
    fn start(&mut self, cancelled: &dyn Fn() -> bool) -> Result<(Session, Vec<(f32, f32)>), DecodeError> {
        let (file, kind) = open(&self.path)?;
        if kind != PDF { return Err(DecodeError::Unsupported) }
        // Another program may have written it again. Its pages do not go together with the sizes and pages that are shown.
        let version = file.metadata().map_err(|e| no_access(&e)).map(|m| (m.len(), m.last_write_time()))?;
        if *self.version.get_or_insert(version) != version { return Err(DecodeError::Damaged) }
        if cancelled() { return Err(DecodeError::TimedOut) }
        let child = Session::new(file, self.kind).map_err(not_started)?;
        let h = child.answer(self.limit, cancelled)?;
        verdict(h.answer)?;
        if !(1..=MOST_PAGES).contains(&h.pages) { return Err(DecodeError::Damaged) }
        let good = |n: f32| (1.0..=20_000.0).contains(&n);
        let sizes = child.memory.copy::<[f32; 2]>(h.pages as usize).into_iter().map(|[w, h]| if good(w) && good(h) { (w, h) } else { (793.7, 1122.5) }); // A4
        Ok((child, sizes.collect()))
    }
}

/// A child that stays and draws what `ask` asks for. `drawn` counts its good answers.
struct Session { child: Child, memory: Mapped, ask: OwnedHandle, done: OwnedHandle, drawn: u32 }
impl Session {
    fn new(file: File, kind: &str) -> WinResult<Session> {
        let event = || unsafe { CreateEventW(None, false, false, None).map(own) };
        let ((section, memory), ask, done) = (Mapped::section(MOST_BYTES)?, event()?, event()?);
        let child = spawn(&[raw(&file), raw(&section), raw(&ask), raw(&done)], kind)?;
        Ok(Session { child, memory, ask, done, drawn: 0 })
    }
    /// Read once, because the child still runs and may change it at any moment.
    fn answer(&self, limit: Duration, cancelled: &dyn Fn() -> bool) -> Result<Header, DecodeError> {
        let since = Instant::now();
        loop {
            match unsafe { WaitForMultipleObjects(&[raw(&self.done), raw(&self.child.process)], false, 20) } {
                WAIT_OBJECT_0 => return Ok(unsafe { self.memory.header().read_volatile() }),
                WAIT_TIMEOUT => if cancelled() || since.elapsed() >= limit { return Err(DecodeError::TimedOut) },
                _ => return Err(DecodeError::Damaged), // it has ended
            }
        }
    }
    fn draw(&mut self, page: u32, w: u32, h: u32, limit: Duration, cancelled: &dyn Fn() -> bool) -> Result<Image, DecodeError> {
        unsafe {
            ResetEvent(raw(&self.done))?; // an answer that nobody has asked for does not count
            self.memory.header().write_volatile(Header { page, w, h, ..Default::default() });
            SetEvent(raw(&self.ask))?;
        }
        let bgra = self.memory.copy(check(&self.answer(limit, cancelled)?, (w, h))?);
        self.drawn += 1;
        Ok(Image { w, h, bgra })
    }
}

/// The job ends the process when it is dropped.
struct Child { process: OwnedHandle, _job: OwnedHandle }

#[cfg(not(test))]
const ROLE: &str = "--decode";
#[cfg(test)]
const ROLE: &str = "--ignored --exact --test-threads=1 decode::tests::the_child";

/// Starts our own program as a decoder. It gets these handles and nothing else of ours: file, section, and for a PDF the events `ask` and `done`.
fn spawn(handles: &[HANDLE], kind: &str) -> WinResult<Child> {
    let (token, job) = (low_rights()?, tight_job()?);
    let copies = handles.iter().map(|h| for_child(*h)).collect::<WinResult<Vec<_>>>()?;
    let handles: Vec<HANDLE> = copies.iter().map(raw).collect();
    let numbers: Vec<String> = handles.iter().map(|h| (h.0 as usize).to_string()).collect();
    let (always, events) = numbers.split_at(2);
    let events = if events.is_empty() { "0".into() } else { events.join(",") };
    let mut line = wide(&format!("\"{}\" {ROLE} {} {kind} {events}", launch::own_exe().display(), always.join(" ")));
    let folder = wide(&launch::known_folder(&FOLDERID_System).unwrap_or_default().to_string_lossy());
    let jobs = [raw(&job)];
    unsafe {
        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 2, None, &mut size); // only asks for the size
        let mut buf = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 2, None, &mut size)?;
        let mut pi = PROCESS_INFORMATION::default();
        let add = |what: u32, values: &[HANDLE]| UpdateProcThreadAttribute(list, 0, what as usize, Some(values.as_ptr().cast()), size_of_val(values), None, None);
        let r = add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles).and_then(|()| add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)).and_then(|()| {
            let mut si = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_FORCEOFFFEEDBACK; // no busy pointer
            CreateProcessAsUserW(Some(raw(&token)), None, Some(PWSTR(line.as_mut_ptr())), None, None, true, EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW, None, PCWSTR(folder.as_ptr()), &si.StartupInfo, &mut pi)
        });
        DeleteProcThreadAttributeList(list);
        r?;
        drop(own(pi.hThread));
        Ok(Child { process: own(pi.hProcess), _job: job })
    }
}
/// A second handle that can be inherited. It lives only while the child starts, so that no other program of ours gets it too.
fn for_child(h: HANDLE) -> WinResult<OwnedHandle> {
    let mut copy = HANDLE::default();
    unsafe { DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &mut copy, 0, true, DUPLICATE_SAME_ACCESS)?; }
    Ok(own(copy))
}
/// Our own rights without the privileges, at low integrity: such a process cannot write to the user's files or send messages to other windows.
fn low_rights() -> WinResult<OwnedHandle> {
    unsafe {
        let (mut ours, mut fewer, mut less) = (HANDLE::default(), HANDLE::default(), HANDLE::default());
        // Never ask for more here: Windows does not let the helper of an administrator change its own token.
        OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY, &mut ours)?;
        let ours = own(ours);
        CreateRestrictedToken(raw(&ours), DISABLE_MAX_PRIVILEGE, None, None, None, &mut fewer)?;
        let fewer = own(fewer);
        // That handle can do no more than the first one. A copy is ours to change, and Windows still sees that it was made from our own token.
        DuplicateTokenEx(raw(&fewer), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT, None, SecurityAnonymous, TokenPrimary, &mut less)?;
        let less = own(less);
        let mut sid = [0u32; SECURITY_MAX_SID_SIZE as usize / 4];
        let sid_at = PSID(sid.as_mut_ptr().cast());
        CreateWellKnownSid(WinLowLabelSid, None, Some(sid_at), &mut (size_of_val(&sid) as u32))?;
        let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid_at, Attributes: SE_GROUP_INTEGRITY as u32 } };
        SetTokenInformation(raw(&less), TokenIntegrityLevel, (&raw const label).cast(), size_of_val(&label) as u32 + GetLengthSid(sid_at))?;
        Ok(less)
    }
}
fn tight_job() -> WinResult<OwnedHandle> {
    unsafe {
        let job = own(CreateJobObjectW(None, None)?);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION { JobMemoryLimit: 2 << 30, ..Default::default() };
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        SetInformationJobObject(raw(&job), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)?;
        // No clipboard, no windows of other programs, no signing out.
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_READCLIPBOARD | JOB_OBJECT_UILIMIT_WRITECLIPBOARD | JOB_OBJECT_UILIMIT_HANDLES | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_DESKTOP | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS | JOB_OBJECT_UILIMIT_EXITWINDOWS,
        };
        SetInformationJobObject(raw(&job), JobObjectBasicUIRestrictions, (&raw const ui).cast(), size_of_val(&ui) as u32)?;
        Ok(job)
    }
}

// ---- The child ----

/// The child's `main`. Arguments: file, section, kind, and for a PDF the two events (`<ask>,<done>`), else 0. Everything else is in the header of the section.
pub fn child(args: [&str; 4]) -> i32 {
    let [file, section, kind, events] = args;
    let handle = |s: &str| s.parse::<usize>().ok().map(|n| HANDLE(n as _));
    let pair = events.split_once(',').and_then(|(ask, done)| handle(ask).zip(handle(done)));
    let fits = if kind == PDF { pair.is_some() } else { events == "0" };
    let (true, Some(file), Some(section)) = (fits, handle(file), handle(section)) else { return 2 };
    let Ok(memory) = Mapped::new(section) else { return 2 };
    let mut file = unsafe { File::from_raw_handle(file.0) };
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if let Some((ask, done)) = pair { serve(file, &memory, ask, done); return 0 }
    let mut h = unsafe { memory.header().read_volatile() };
    let room = Room { w: h.room_w as i32, h: h.room_h as i32, dpi: h.dpi, fixed: h.fixed != 0 };
    let result = if kind == SVG { svg(&mut file, room) } else { picture(&file, room) };
    h.answer = match result {
        Ok((image, full)) if picture_bytes(h.room_w, h.room_h).is_some_and(|most| image.bgra.len() <= most) => {
            unsafe { std::ptr::copy_nonoverlapping(image.bgra.as_ptr(), memory.pixels(), image.bgra.len()) }
            (h.w, h.h, h.full_w, h.full_h) = (image.w, image.h, full.0, full.1);
            DONE
        }
        Ok(_) => DAMAGED,
        Err(e) => code(e),
    };
    unsafe { memory.header().write_volatile(h) }
    0
}
fn code(e: DecodeError) -> u32 {
    match e { DecodeError::Damaged | DecodeError::TimedOut => DAMAGED, DecodeError::Unsupported | DecodeError::NotStarted => UNSUPPORTED, DecodeError::Locked => LOCKED }
}
/// The child of a `Reader`. First it says how many pages there are and how big, then it draws every page that is asked for.
fn serve(file: File, memory: &Mapped, ask: HANDLE, done: HANDLE) {
    let say = |h: Header| unsafe { memory.header().write_volatile(h); let _ = SetEvent(done); };
    let document = match document(file) { Ok(d) => d, Err(e) => return say(Header { answer: code(e), ..Default::default() }) };
    let pages = document.PageCount().unwrap_or(0).min(MOST_PAGES);
    let size = |page| document.GetPage(page).and_then(|p| p.Size()).map_or([0.0; 2], |s| [s.Width, s.Height]);
    let sizes: Vec<[f32; 2]> = (0..pages).map(size).collect();
    unsafe { std::ptr::copy_nonoverlapping(sizes.as_ptr(), memory.pixels().cast(), sizes.len()) }
    say(Header { answer: if pages > 0 { DONE } else { DAMAGED }, pages, ..Default::default() });
    let canvas = unsafe { Canvas::new() };
    let draw = |h: &Header| -> Result<(), DecodeError> {
        page_bytes(h.w, h.h).ok_or(DecodeError::Unsupported)?;
        let image = unsafe { canvas.as_ref().map_err(Clone::clone)?.page(&document.GetPage(h.page)?, h.w, h.h)? };
        unsafe { std::ptr::copy_nonoverlapping(image.bgra.as_ptr(), memory.pixels(), image.bgra.len()) }
        Ok(())
    };
    // This wait needs no limit: the job ends this process together with the parent.
    while unsafe { WaitForSingleObject(ask, INFINITE) } == WAIT_OBJECT_0 {
        let h = unsafe { memory.header().read_volatile() };
        say(Header { answer: draw(&h).map_or_else(code, |()| DONE), ..h });
    }
}
impl From<windows::core::Error> for DecodeError {
    fn from(e: windows::core::Error) -> DecodeError {
        // The last two: the codec from the Store is missing.
        let unknown = [WINCODEC_ERR_COMPONENTNOTFOUND, WINCODEC_ERR_UNKNOWNIMAGEFORMAT, WINCODEC_ERR_COMPONENTINITIALIZEFAILURE, REGDB_E_CLASSNOTREG];
        if unknown.contains(&e.code()) { DecodeError::Unsupported } else if e.code() == HRESULT::from_win32(ERROR_WRONG_PASSWORD.0) { DecodeError::Locked } else { DecodeError::Damaged }
    }
}

fn wic() -> WinResult<IWICImagingFactory> { unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) } }

/// Also gives the size of the original.
fn picture(file: &File, room: Room) -> Result<(Image, (u32, u32)), DecodeError> {
    unsafe {
        let factory = wic()?;
        let decoder = factory.CreateDecoderFromFileHandle(raw(file).0 as usize, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = best_frame(&decoder)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        if w == 0 || h == 0 { return Err(DecodeError::Damaged) }
        let turn = orientation(&frame);
        let turned = |(w, h): (u32, u32)| if turn >= 5 { (h, w) } else { (w, h) };
        let full = turned((w, h));
        let image = pixels(&factory, &frame, (w, h), turned(picture_size(full, false, room)))?;
        Ok((upright(image, turn), full))
    }
}
/// The first one, but the biggest of an icon.
unsafe fn best_frame(decoder: &IWICBitmapDecoder) -> WinResult<IWICBitmapFrameDecode> {
    unsafe {
        let format = decoder.GetContainerFormat()?;
        let count = if format == GUID_ContainerFormatIco || format == CONTAINER_CUR { decoder.GetFrameCount()?.min(64) } else { 1 };
        let frames = (0..count).filter_map(|i| decoder.GetFrame(i).ok());
        frames.max_by_key(|f| { let (mut w, mut h) = (0, 0); let _ = f.GetSize(&mut w, &mut h); w }).map_or_else(|| decoder.GetFrame(0), Ok)
    }
}
/// Not in the bindings: `GUID_ContainerFormatCur`.
const CONTAINER_CUR: GUID = GUID::from_u128(0x0444f35f_587c_4570_9646_64dcd8f17573);

/// Scaled from `full` to `to`, as premultiplied BGRA in the colours of an ordinary monitor.
unsafe fn pixels(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode, full: (u32, u32), (w, h): (u32, u32)) -> WinResult<Image> {
    unsafe {
        let scaled = |source: &IWICBitmapSource, how| -> WinResult<IWICBitmapSource> { let s = factory.CreateBitmapScaler()?; s.Initialize(source, w, h, how)?; s.cast() };
        let converted = |source: IWICBitmapSource| -> WinResult<IWICBitmapSource> {
            let converter = factory.CreateFormatConverter()?;
            converter.Initialize(&to_srgb(factory, frame, &source).unwrap_or(source), &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            converter.cast()
        };
        let mut bgra = vec![0; bytes(w, h).ok_or(WINCODEC_ERR_IMAGESIZEOUTOFRANGE)?];
        let grows = w > full.0 || h > full.1;
        // Shrunk first, because a JPEG can then be read in a smaller size. Enlarged last, so that no palette and no clear pixel can spoil the mixing.
        let source = if grows { scaled(&converted(frame.cast()?)?, WICBitmapInterpolationModeCubic)? } else { converted(scaled(&frame.cast()?, WICBitmapInterpolationModeFant)?)? };
        source.CopyPixels(std::ptr::null(), w * 4, &mut bgra)?;
        // Beside an edge, this filter goes a little too far. A colour above its alpha would turn into another one.
        if grows { for px in bgra.as_chunks_mut::<4>().0 { for i in 0..3 { px[i] = px[i].min(px[3]) } } }
        Ok(Image { w, h, bgra })
    }
}
/// Photos from phones and cameras often carry their own colour space and look pale without this. None: nothing to convert, or it cannot be done.
unsafe fn to_srgb(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode, source: &IWICBitmapSource) -> Option<IWICBitmapSource> {
    unsafe {
        let mut found = [Some(factory.CreateColorContext().ok()?)];
        let mut count = 0;
        frame.GetColorContexts(&mut found, &mut count).ok()?;
        if count == 0 { return None }
        let srgb = factory.CreateColorContext().ok()?;
        srgb.InitializeFromExifColorSpace(1).ok()?;
        let transform = factory.CreateColorTransformer().ok()?;
        transform.Initialize(source, found[0].as_ref()?, &srgb, &GUID_WICPixelFormat32bppBGRA).ok()?;
        transform.cast().ok()
    }
}
/// The EXIF number: 1 is upright, 2 to 4 are mirrored or upside down, 5 to 8 lie on their side.
unsafe fn orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    let mut value = PROPVARIANT::default();
    let read = unsafe { frame.GetMetadataQueryReader().and_then(|m| m.GetMetadataByName(w!("System.Photo.Orientation"), &mut value)) };
    read.ok().and_then(|()| u16::try_from(&value).ok()).filter(|n| (1..=8).contains(n)).unwrap_or(1)
}
fn upright(from: Image, orientation: u16) -> Image {
    if orientation == 1 { return from }
    let (fw, fh) = (from.w as usize, from.h as usize);
    let (w, h) = if orientation >= 5 { (fh, fw) } else { (fw, fh) };
    let pixels = from.bgra.as_chunks::<4>().0;
    let mut bgra = Vec::with_capacity(from.bgra.len());
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = match orientation {
                2 => (fw - 1 - x, y),
                3 => (fw - 1 - x, fh - 1 - y),
                4 => (x, fh - 1 - y),
                5 => (y, x),
                6 => (y, fh - 1 - x),
                7 => (fw - 1 - y, fh - 1 - x),
                _ => (fw - 1 - y, x),
            };
            bgra.extend_from_slice(&pixels[fy * fw + fx]);
        }
    }
    Image { w: w as u32, h: h as u32, bgra }
}

/// The whole file, if it is not longer than `most`.
fn content(file: &mut File, most: u64) -> Result<Vec<u8>, DecodeError> {
    let len = file.metadata().map_err(|_| DecodeError::Damaged)?.len();
    if len > most { return Err(DecodeError::Unsupported) }
    let mut data = Vec::with_capacity(len as usize);
    file.take(most).read_to_end(&mut data).map_err(|_| DecodeError::Damaged)?;
    Ok(data)
}

fn svg(file: &mut File, room: Room) -> Result<(Image, (u32, u32)), DecodeError> {
    let data = content(file, 64 << 20)?;
    let mut options = usvg::Options { font_family: "Segoe UI".into(), ..Default::default() };
    // The normal one would open every file the picture names.
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let is_packed = data.starts_with(&[0x1F, 0x8B]);
    if is_packed || data.windows(5).any(|w| w == b"<text") {
        let mut fonts = usvg::fontdb::Database::new();
        if let Some(folder) = launch::known_folder(&FOLDERID_Fonts) { fonts.load_fonts_dir(folder) }
        fonts.set_sans_serif_family("Segoe UI");
        fonts.set_monospace_family("Cascadia Mono");
        options.fontdb = Arc::new(fonts);
    }
    let tree = usvg::Tree::from_data(&data, &options).map_err(|_| DecodeError::Damaged)?;
    let (true_w, true_h) = (tree.size().width() as f64, tree.size().height() as f64);
    let whole = |n: f64| n.ceil().clamp(1.0, u32::MAX as f64) as u32;
    let full = (whole(true_w), whole(true_h));
    let (w, h) = picture_size(full, true, room);
    let (kx, ky) = (w as f64 / true_w, h as f64 / true_h);
    // A drawing of 1.5 x 1 now has the place of 2 x 1. It stands in the middle, unless the difference is too small to be seen.
    let k = kx.min(ky);
    let (kx, ky) = if kx.max(ky) < k * 1.01 { (kx, ky) } else { (k, k) };
    let at = tiny_skia::Transform::from_translate(((w as f64 - true_w * kx) / 2.0) as f32, ((h as f64 - true_h * ky) / 2.0) as f32).pre_scale(kx as f32, ky as f32);
    let mut map = tiny_skia::Pixmap::new(w, h).ok_or(DecodeError::Damaged)?;
    resvg::render(&tree, at, &mut map.as_mut());
    let mut bgra = map.take();
    for px in bgra.as_chunks_mut::<4>().0 { px.swap(0, 2) }
    Ok((Image { w, h, bgra }, full))
}

/// Reads it into memory, so that the file is free again.
fn document(mut file: File) -> Result<PdfDocument, DecodeError> {
    let data = content(&mut file, 512 << 20)?;
    drop(file);
    let stream = unsafe { SHCreateMemStream(Some(&data)) }.ok_or(DecodeError::Damaged)?;
    drop(data);
    let stream: IRandomAccessStream = unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT)? };
    Ok(PdfDocument::LoadFromStreamAsync(&stream)?.join()?)
}
/// Draws pages without the graphics card. `PdfPage::RenderToStreamAsync` would use it, and then the page waits for NVIDIA's driver, which builds its
/// shaders on threads of the lowest priority, in every new process again. While the PC was overloaded that took more than 10 s. Without load a page needs
/// 54 ms this way and 212 ms the other [M].
struct Canvas { device: ID3D11Device, context: ID3D11DeviceContext, renderer: IPdfRendererNative }
impl Canvas {
    unsafe fn new() -> WinResult<Canvas> {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
            let (Some(device), Some(context)) = (device, context) else { return Err(E_FAIL.into()) };
            // The document comes from this DLL, so it is loaded already. Linked in the usual way, all our processes would load it.
            let create = GetProcAddress(GetModuleHandleW(w!("Windows.Data.Pdf.dll"))?, s!("PdfCreateRenderer")).ok_or(E_FAIL)?;
            let create: unsafe extern "system" fn(*mut c_void, *mut Option<IPdfRendererNative>) -> HRESULT = std::mem::transmute(create);
            let mut renderer = None;
            create(device.cast::<IDXGIDevice>()?.as_raw(), &mut renderer).ok()?;
            Ok(Canvas { device, context, renderer: renderer.ok_or(E_FAIL)? })
        }
    }
    unsafe fn page(&self, page: &PdfPage, w: u32, h: u32) -> WinResult<Image> {
        unsafe {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default()
            };
            let mut texture = None;
            self.device.CreateTexture2D(&d, None, Some(&mut texture))?;
            let texture = texture.ok_or(E_FAIL)?;
            let paper = D2D_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
            let how = PDF_RENDER_PARAMS { DestinationWidth: w, DestinationHeight: h, BackgroundColor: paper, ..Default::default() };
            self.renderer.RenderPageToSurface(page, &texture.cast::<IDXGISurface>()?, POINT::default(), Some(&how))?;
            Ok(crate::agent::shot::capture::read(&self.device, &self.context, &texture)?.image)
        }
    }
}

/// Files for the tests of Quick Look, made on the spot.
#[cfg(test)]
pub(crate) mod samples {
    use super::*;
    use windows::Win32::System::Com::{STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};

    /// Red and green above, blue and white below.
    pub const CORNERS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
    /// None: this PC cannot write that format.
    pub fn picture(format: &GUID, w: u32, h: u32, orientation: Option<u16>) -> Option<Vec<u8>> {
        let bgr: Vec<u8> = (0..w * h).flat_map(|i| { let [r, g, b] = CORNERS[(i / w >= h / 2) as usize * 2 + (i % w >= w / 2) as usize]; [b, g, r] }).collect();
        encode(format, w, h, &bgr, orientation)
    }
    pub fn encode(format: &GUID, w: u32, h: u32, bgr: &[u8], orientation: Option<u16>) -> Option<Vec<u8>> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let stream = SHCreateMemStream(None).unwrap();
            let factory = wic().unwrap();
            let encoder = factory.CreateEncoder(format, std::ptr::null()).ok()?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
            let (mut frame, mut options) = (None, None);
            encoder.CreateNewFrame(&mut frame, &mut options).ok()?;
            let frame = frame?;
            frame.Initialize(options.as_ref()).ok()?;
            frame.SetSize(w, h).ok()?;
            let mut pixel = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut pixel).ok()?;
            if let Some(n) = orientation { frame.GetMetadataQueryWriter().and_then(|m| m.SetMetadataByName(w!("System.Photo.Orientation"), &PROPVARIANT::from(n))).ok()? }
            let source = factory.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat24bppBGR, w * 3, bgr).unwrap();
            frame.WriteSource(&WICConvertBitmapSource(&pixel, &source).ok()?, std::ptr::null()).ok()?;
            frame.Commit().ok()?;
            encoder.Commit().ok()?;
            let mut info = STATSTG::default();
            stream.Stat(&mut info, STATFLAG_NONAME).unwrap();
            stream.Seek(0, STREAM_SEEK_SET, None).unwrap();
            let mut data = vec![0u8; info.cbSize as usize];
            let mut read = 0;
            stream.Read(data.as_mut_ptr().cast(), data.len() as u32, Some(&mut read)).unwrap();
            assert_eq!(read as usize, data.len());
            Some(data)
        }
    }
    /// Pages of 612 x 792 points. The left half of page 1 is red, of page 2 green, of page 3 blue, of page 4 red again and so on.
    pub fn pdf(pages: usize, password: bool) -> Vec<u8> { pdf_of(&(0..pages).map(|i| (612, 792, half(i, 612, 792))).collect::<Vec<_>>(), password) }
    /// Fills the left half of page `i`, which counts from 0.
    pub fn half(i: usize, w: u32, h: u32) -> String { let [r, g, b] = CORNERS[i % 3].map(|c| c / 255); format!("{r} {g} {b} rg 0 0 {} {h} re f", w / 2) }
    /// Width and height in points, and what is drawn. `/F1` is Helvetica.
    pub fn pdf_of(pages: &[(u32, u32, String)], password: bool) -> Vec<u8> {
        let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 3 + 2 * i)).collect();
        let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_owned(), format!("<</Type/Pages/Kids[{kids}]/Count {}>>", pages.len())];
        for (i, (w, h, draw)) in pages.iter().enumerate() {
            objects.push(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w} {h}]/Contents {} 0 R/Resources<</Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>>>", 4 + 2 * i));
            objects.push(format!("<</Length {}>>\nstream\n{draw}\nendstream", draw.len()));
        }
        let mut lock = String::new();
        if password {
            // Made up numbers: no password fits, so also not the empty one.
            let (number, id) = ("5a".repeat(32), "<00112233445566778899aabbccddeeff>");
            objects.push(format!("<</Filter/Standard/V 1/R 2/P -4/O<{number}>/U<{number}>>>"));
            lock = format!("/Encrypt {} 0 R/ID[{id}{id}]", objects.len());
        }
        let mut file = "%PDF-1.4\n".to_owned();
        let mut table = String::new();
        for (i, o) in objects.iter().enumerate() {
            table += &format!("{:010} 00000 n \n", file.len());
            file += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let (at, count) = (file.len(), objects.len() + 1);
        file += &format!("xref\n0 {count}\n0000000000 65535 f \n{table}trailer<</Size {count}/Root 1 0 R{lock}>>\nstartxref\n{at}\n%%EOF");
        file.into_bytes()
    }
    /// An own folder next to the test program. It is removed at the end of the test.
    pub struct Folder(pub PathBuf);
    impl Folder {
        pub fn new(name: &str) -> Folder {
            let path = launch::own_exe().parent().unwrap().join(format!("mbw-ql-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }
        pub fn file(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf { let p = self.0.join(name); std::fs::write(&p, data).unwrap(); p }
    }
    impl Drop for Folder { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    /// For a test that changes something which all tests share. `test` is ignored and gets the file in MBW_TEST_FILE.
    pub fn in_own_process(test: &str, file: &Path) {
        let o = std::process::Command::new(launch::own_exe()).args(["--ignored", "--exact", "--nocapture", test]).env("MBW_TEST_FILE", file).output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)); println!("{said}"); assert!(o.status.success() && said.contains("1 passed"), "{said}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::samples::{CORNERS, Folder, half, in_own_process, pdf as pdf_file, pdf_of, picture as sample};

    /// The decoder process of these tests is this test program with this one test. `cargo test` skips it.
    #[test] #[ignore = "started by the other tests"] fn the_child() {
        let args: Vec<String> = std::env::args().collect();
        let [_, _, _, _, _, file, section, kind, events] = &args[..] else { return };
        launch::harden_process(false);
        let m = Mapped::new(HANDLE(section.parse::<usize>().unwrap() as _)).unwrap();
        let answer = |h: Header| unsafe { m.header().write_volatile(h) };
        let good = Header { answer: DONE, w: 1, h: 1, full_w: 1, full_h: 1, ..Default::default() };
        match kind.as_str() {
            "sleeps" => std::thread::sleep(Duration::from_secs(60)),
            "crashes" => std::process::abort(),
            "eats" => { let mut all: Vec<Vec<u8>> = vec![]; for _ in 0..40 { all.push(vec![1; 100 << 20]) } answer(good) }
            "lies" => answer(Header { w: 40_000, h: 40_000, ..good }),
            "of no size" => answer(Header { full_w: 0, ..good }),
            "snoops" => {
                // Bits of `full_w`: could write a file, could start a program, could read what is next to the other files.
                let next = launch::own_exe().with_file_name("mbw-decoder-was-here");
                let (wrote, started) = (std::fs::write(&next, "x").is_ok(), std::process::Command::new(launch::own_exe()).arg("--list").spawn().is_ok());
                let found = 1 + wrote as u32 + 2 * started as u32; answer(Header { full_w: found, w: found, ..good })
            }
            "pdf-in-a-hurry" => {
                // Behind the header there is room for a number that the parent can read: 1, and one more for every such thread.
                let most = unsafe { m.header().cast::<u32>().add(15) }; let at = most as usize;
                std::thread::spawn(move || loop { let n = 1 + lowest_threads(); unsafe { let most = at as *mut u32; most.write_volatile(most.read_volatile().max(n)) } std::thread::sleep(Duration::from_millis(2)) });
                child([file, section, PDF, events]);
            }
            k if k.starts_with("pdf-") => pretend(k, &m, events),
            _ => std::process::exit(child([file, section, kind, events])),
        }
        std::process::exit(0)
    }
    /// The child of a `Reader` that keeps to the rules except for one. Each page is empty but for the number of its process.
    fn pretend(kind: &str, m: &Mapped, events: &str) {
        let (ask, done) = events.split_once(',').unwrap(); let event = |s: &str| HANDLE(s.parse::<usize>().unwrap() as _);
        let say = |h: Header| unsafe { m.header().write_volatile(h); SetEvent(event(done)).unwrap() };
        let mut sizes = vec![[100f32, 200.0]; if kind == "pdf-long" { 205 } else { 5 }];
        if kind == "pdf-odd-sizes" { sizes.extend([[f32::NAN, 5.0], [0.0, 100.0], [f32::INFINITY, 1.0], [5.0, -5.0], [100.0, 20_001.0], [1.0, 20_000.0]]) }
        unsafe { std::ptr::copy_nonoverlapping(sizes.as_ptr(), m.pixels().cast(), sizes.len()) }
        say(Header { answer: DONE, pages: match kind { "pdf-empty" => 0, "pdf-endless" => u32::MAX, "pdf-too-long" => MOST_PAGES + 1, _ => sizes.len() as u32 }, ..Default::default() });
        if kind == "pdf-unasked" { loop { say(Header { answer: DONE, w: 10, h: 20, pages: sizes.len() as u32, ..Default::default() }); std::thread::sleep(Duration::from_micros(300)) } }
        for n in 1.. {
            if unsafe { WaitForSingleObject(event(ask), 60_000) } != WAIT_OBJECT_0 { return }
            let h = unsafe { m.header().read_volatile() };
            match kind { "pdf-dies" => std::process::abort(), "pdf-dies-at-its-second" if n == 2 => std::process::abort(), "pdf-refuses-its-second" if n == 2 => { say(Header { answer: DAMAGED, ..h }); continue } "pdf-stalls" => std::thread::sleep(Duration::from_secs(60)), "pdf-stalls-at-its-second" if n == 2 => std::thread::sleep(Duration::from_secs(60)), "pdf-says-nothing" => { unsafe { SetEvent(event(done)).unwrap() } continue } _ => {} }
            unsafe { m.pixels().cast::<u32>().write_volatile(std::process::id()) }
            say(Header { answer: DONE, w: h.w + (kind == "pdf-too-wide") as u32, h: h.h - (kind == "pdf-too-low") as u32, ..h });
            if kind == "pdf-one-each" { return }
            if kind == "pdf-twice" { std::thread::sleep(Duration::from_millis(20)); say(Header { answer: DAMAGED, ..h }) }
        }
    }

    /// Threads of this process that get no turn while any other program is busy.
    fn lowest_threads() -> u32 {
        use windows::Win32::System::Diagnostics::ToolHelp::*;
        let (snap, mut e, mut n, mut all) = (unsafe { own(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).unwrap()) }, THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() }, 0, 0);
        let mut more = unsafe { Thread32First(raw(&snap), &mut e) }.is_ok();
        while more { if e.th32OwnerProcessID == std::process::id() { all += 1; n += (e.tpBasePri <= 1) as u32 } more = unsafe { Thread32Next(raw(&snap), &mut e) }.is_ok() }
        assert!(all > 0); n
    }

    const NEVER: &dyn Fn() -> bool = &|| false;
    /// One pixel of a picture is one pixel of the screen.
    fn room(w: i32, h: i32) -> Room { Room { w, h, dpi: 96, fixed: false } }
    fn px(i: &Image, x: u32, y: u32) -> [u8; 4] { let at = ((y * i.w + x) * 4) as usize; i.bgra[at..at + 4].try_into().unwrap() }
    fn near(px: [u8; 4], rgb: [u8; 3]) -> bool { px[3] == 255 && px[..3].iter().zip([rgb[2], rgb[1], rgb[0]]).all(|(a, b)| a.abs_diff(b) < 40) }
    /// The colours in the middle of the four quarters: above left, above right, below left, below right.
    fn corners(i: &Image) -> [Option<usize>; 4] { [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| CORNERS.iter().position(|c| near(px(i, i.w * x / 4, i.h * y / 4), *c))) }
    const UPRIGHT: [Option<usize>; 4] = [Some(0), Some(1), Some(2), Some(3)];

    #[test] fn the_content_decides_and_the_name_helps() {
        for (head, extension, want) in [
            (&b"\x89PNG\r\n\x1a\n"[..], "txt", Some(PICTURE)), (b"\xFF\xD8\xFF\xE0", "", Some(PICTURE)), (b"GIF89a", "png", Some(PICTURE)), (b"\0\0\x01\0\x01\0", "", Some(PICTURE)),
            (b"RIFF\x1a\0\0\0WEBPVP8L", "", Some(PICTURE)), (b"RIFF\x1a\0\0\0WAVEfmt ", "", None), (b"\0\0\0\x18ftypheic\0\0", "", Some(PICTURE)), (b"\0\0\0\x18ftypisom\0\0", "", None),
            (b"\0\0\0\x18ftyp", "", None), (b"BM\x36\0\0\0\0\0\0\0\x36", "", Some(PICTURE)), (b"BMW is a car", "txt", None),
            (b"%PDF-1.7", "txt", Some(PDF)), (b"garbage", "pdf", Some(PDF)), (b"see %PDF-1.7", "txt", None),
            (b"\xEF\xBB\xBF  <svg xmlns", "", Some(SVG)), (b"<?xml version", "svg", Some(SVG)), (b"<?xml version", "xml", None), (b"<html><svg", "html", None), (b"\x1F\x8B\x08", "svgz", Some(SVG)), (b"\x1F\x8B\x08", "gz", None),
            (b"unknown", "nef", Some(PICTURE)), (b"hello", "txt", None), (b"", "", None), (b"", "jpg", Some(PICTURE)), (b"x", "p", None), (b"x", "", None),
        ] { assert_eq!(kind(head, extension), want, "{:?} {extension}", String::from_utf8_lossy(head)) }
    }
    #[test] fn sizes_are_checked() {
        let good = Header { answer: DONE, w: 100, h: 50, ..Default::default() };
        assert_eq!(check(&good, (100, 50)), Ok(20_000));
        for (h, want) in [
            (Header { answer: 0, ..good }, DecodeError::Damaged), (Header { answer: 77, ..good }, DecodeError::Damaged), (Header { answer: UNSUPPORTED, ..good }, DecodeError::Unsupported), (Header { answer: LOCKED, ..good }, DecodeError::Locked),
            (Header { w: 101, ..good }, DecodeError::Damaged), (Header { h: 51, ..good }, DecodeError::Damaged), (Header { w: 99, ..good }, DecodeError::Damaged), (Header { w: 50, h: 100, ..good }, DecodeError::Damaged), (Header { w: u32::MAX, h: u32::MAX, ..good }, DecodeError::Damaged),
        ] { assert_eq!(check(&h, (100, 50)), Err(want), "{h:?}") }
        // The size that we want ourselves can be nonsense, too.
        for (w, h) in [(0, 5), (5, 0), (60_000, 60_000), (u32::MAX, u32::MAX)] { assert_eq!(check(&Header { w, h, ..good }, (w, h)), Err(DecodeError::Damaged)) }
        assert_eq!(bytes(8192, 8192), Some(MOST_PIXEL_BYTES)); assert_eq!(bytes(8192, 8193), None); assert_eq!(bytes(0, 5), None);
        assert_eq!(page_bytes(16_384, 1536), Some(MOST_BYTES)); assert_eq!(page_bytes(16_384, 1537), None); assert_eq!(page_bytes(16_385, 1), None); assert_eq!(page_bytes(1, 16_385), None); assert_eq!(page_bytes(1, 0), None);
        assert!(size_of::<Header>() <= PIXELS_AT - 4); assert!(MOST_PAGES as usize * size_of::<[f32; 2]>() <= MOST_BYTES);
    }
    #[test] fn every_orientation_ends_upright() {
        // 2 x 3 pixels that are all different. Each orientation is undone by the opposite one.
        let plain = Image { w: 2, h: 3, bgra: (0..24).collect() };
        for (n, back) in [(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 8), (7, 7), (8, 6)] {
            let turned = upright(plain.clone(), n); assert_eq!((turned.w, turned.h), if n >= 5 { (3, 2) } else { (2, 3) });
            if n != 1 { assert_ne!(turned.bgra, plain.bgra) } assert_eq!(upright(turned, back).bgra, plain.bgra, "{n}");
        }
        // 6 is a photo taken with the phone upright: the camera's left edge is the top.
        let t = upright(plain, 6); assert_eq!(px(&t, 0, 0), [16, 17, 18, 19]); assert_eq!(px(&t, 2, 0), [0, 1, 2, 3]);
    }

    #[test] fn pictures_of_all_kinds() {
        let d = Folder::new("pictures");
        std::thread::scope(|s| for (name, format, may_fail) in [
            ("a.png", GUID_ContainerFormatPng, false), ("b.jpg", GUID_ContainerFormatJpeg, false), ("c.tif", GUID_ContainerFormatTiff, false), ("d.bmp", GUID_ContainerFormatBmp, false),
            ("e.gif", GUID_ContainerFormatGif, false), ("f.jxr", GUID_ContainerFormatWmp, false), ("g.heic", GUID_ContainerFormatHeif, true),
        ] { let d = &d; s.spawn(move || {
            let Some(data) = sample(&format, 640, 480, None) else { assert!(may_fail, "{name}"); println!("{name}: no encoder"); return };
            let t = Instant::now(); let r = decode(&d.file(name, &data), room(320, 1000), NEVER); println!("{name}: {:?}", t.elapsed());
            let r = match r { Err(e) if may_fail => { println!("{name}: {e:?}"); return } r => r.unwrap_or_else(|e| panic!("{name}: {e:?}")) };
            assert_eq!((r.full, r.drawing, r.image.w, r.image.h), ((640, 480), false, 320, 240), "{name}"); assert_eq!(corners(&r.image), UPRIGHT, "{name}");
        }); });
    }
    #[test] fn photos_are_turned_upright() {
        let d = Folder::new("turned");
        std::thread::scope(|s| for (n, want) in [(1u16, [0, 1, 2, 3]), (3, [3, 2, 1, 0]), (6, [2, 0, 3, 1]), (8, [1, 3, 0, 2])] { for (format, ending) in [(GUID_ContainerFormatJpeg, "jpg"), (GUID_ContainerFormatTiff, "tif"), (GUID_ContainerFormatHeif, "heic")] { let d = &d; s.spawn(move || {
            let Some(data) = sample(&format, 400, 200, Some(n)) else { assert_eq!(ending, "heic"); println!("{ending}: no encoder"); return };
            let r = match decode(&d.file(&format!("{n}.{ending}"), &data), room(100, 60), NEVER) { Err(e) if ending == "heic" => { println!("{ending}: {e:?}"); return } r => r.unwrap() };
            let lying = n >= 5; assert_eq!((r.full, r.image.w, r.image.h), if lying { ((200, 400), 30, 60) } else { ((400, 200), 100, 50) }, "{ending} {n}");
            assert_eq!(corners(&r.image), want.map(Some), "{ending} {n}");
        }); } });
    }
    /// By the decoder, so that the window only copies pixels.
    #[test] fn a_long_strip_is_taller_than_the_room() {
        let d = Folder::new("strip"); let red = "<svg xmlns='http://www.w3.org/2000/svg' width='200' height='3000'><rect width='200' height='3000' fill='#f00'/></svg>"; let (png, svg) = (d.file("a.png", sample(&GUID_ContainerFormatPng, 200, 3000, None).unwrap()), d.file("a.svg", red));
        for (file, room, want) in [(&png, room(300, 200), (200, 3000)), (&svg, room(300, 200), (200, 3000)), (&png, Room { fixed: true, ..room(400, 200) }, (400, 6000)), (&svg, Room { fixed: true, ..room(400, 200) }, (400, 6000))] {
            let r = decode(file, room, NEVER).unwrap(); assert_eq!((r.full, (r.image.w, r.image.h)), ((200, 3000), want)); assert_eq!(corners(&r.image), if r.drawing { [Some(0); 4] } else { UPRIGHT });
        }
    }
    #[test] fn small_pictures_are_enlarged() {
        let d = Folder::new("small"); let png_of = |colour: png::ColorType, palette: Option<Vec<u8>>, data: &[u8]| { let mut file = vec![]; let mut e = png::Encoder::new(&mut file, 40, 30); e.set_color(colour); e.set_depth(png::BitDepth::Eight); if let Some(p) = palette { e.set_palette(p) } e.write_header().unwrap().write_image_data(data).unwrap(); file };
        let at = |f: &dyn Fn(usize, usize) -> usize| (0..30 * 40).map(|i| f((i % 40 >= 20) as usize, (i / 40 >= 15) as usize)).collect::<Vec<_>>();
        // Half white over opaque red, blue over nothing at all.
        let glass: Vec<u8> = at(&|x, y| y * 2 + x).into_iter().flat_map(|i| [[255, 255, 255, 128], [0, 0, 255, 255], [255, 0, 0, 255], [9, 9, 9, 0]][i]).collect();
        let palette = at(&|x, y| y * 2 + x).into_iter().map(|i| i as u8).collect::<Vec<_>>();
        let big = Room { w: 900, h: 800, dpi: 144, fixed: false }; let huge = Room { fixed: true, ..big };
        let files = [
            ("glass.png", png_of(png::ColorType::Rgba, None, &glass)), ("palette.png", png_of(png::ColorType::Indexed, Some(CORNERS.concat()), &palette)),
            ("palette.gif", sample(&GUID_ContainerFormatGif, 40, 30, None).unwrap()), ("6.jpg", sample(&GUID_ContainerFormatJpeg, 40, 30, Some(6)).unwrap()), ("8.jpg", sample(&GUID_ContainerFormatJpeg, 40, 30, Some(8)).unwrap()),
        ];
        std::thread::scope(|s| for (name, data) in &files { let d = &d; s.spawn(move || for (room, k) in [(big, 1.5), (huge, 6.0)] {
            let Decoded { image: i, full, drawing } = decode(&d.file(name, data), room, NEVER).unwrap(); let what = format!("{name} {k}");
            let lying = name.ends_with(".jpg"); assert_eq!((full, drawing), (if lying { (30, 40) } else { (40, 30) }, false), "{what}");
            assert_eq!((i.w, i.h), picture_size(full, false, room), "{what}"); assert_eq!((i.w, i.h), if lying { ((30.0 * k) as u32, (40.0 * k) as u32) } else { ((40.0 * k) as u32, (30.0 * k) as u32) }, "{what}");
            assert!(i.bgra.as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])), "{what}: no colour above its alpha");
            // Red fades into nothing, not into black.
            if *name == "glass.png" { assert!((0..i.w).map(|x| px(&i, x, i.h * 3 / 4)).all(|p| p[2].abs_diff(p[3]) < 3), "{what}") }
            // Smooth: at the edge in the middle, no two neighbours differ by the whole step.
            let row: Vec<[u8; 4]> = (0..i.w).map(|x| px(&i, x, i.h / 4)).collect(); let step = row.windows(2).map(|p| (0..4).map(|c| p[0][c].abs_diff(p[1][c])).max().unwrap()).max().unwrap();
            assert!((10..if k > 2.0 { 90 } else { 220 }).contains(&step), "{what}: {step}");
            match *name { "glass.png" => assert_eq!([(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| px(&i, i.w * x / 4, i.h * y / 4)), [[128; 4], [255, 0, 0, 255], [0, 0, 255, 255], [0; 4]], "{what}"), "6.jpg" => assert_eq!(corners(&i), [2, 0, 3, 1].map(Some)), "8.jpg" => assert_eq!(corners(&i), [1, 3, 0, 2].map(Some)), _ => assert_eq!(corners(&i), UPRIGHT, "{what}") }
        }); });
        // A little bigger is not worth it: every pixel stays as it is.
        let r = decode(&d.0.join("glass.png"), Room { w: 43, ..big }, NEVER).unwrap(); assert_eq!((r.image.w, r.image.h), (40, 30)); assert_eq!(r.image.bgra[..4], [128; 4]); assert_eq!(r.image.bgra[19 * 4..21 * 4], [128, 128, 128, 128, 255, 0, 0, 255]);
    }
    #[test] fn a_wrong_name_does_not_matter() {
        let d = Folder::new("names"); let png = sample(&GUID_ContainerFormatPng, 64, 64, None).unwrap(); let small = room(64, 64);
        for name in ["x.jpg", "x.pdf", "x.svg", "x.txt", "x"] {
            let r = decode(&d.file(name, &png), small, NEVER);
            assert_eq!(corners(&r.unwrap().image), UPRIGHT, "{name}"); assert_eq!(format(&d.0.join(name)), Some(Format::Picture));
        }
        for (name, text) in [("a.txt", "hello"), ("b", ""), ("c.jpg", "this is no picture"), ("d.zip", "PK\x03\x04")] { assert_eq!(decode(&d.file(name, text), small, NEVER).unwrap_err(), DecodeError::Unsupported, "{name}"); assert_eq!(format(&d.0.join(name)), (name == "c.jpg").then_some(Format::Picture)) }
        let pdf = d.file("p.jpg", pdf_file(1, false)); assert_eq!(format(&pdf), Some(Format::Pdf)); assert_eq!(decode(&pdf, small, NEVER).unwrap_err(), DecodeError::Unsupported, "for a PDF there is `Reader`"); assert_eq!(Reader::open(&pdf, NEVER).unwrap().sizes().len(), 1);
        for name in ["x.pdf", "a.txt"] { assert_eq!(Reader::open(&d.0.join(name), NEVER).err(), Some(DecodeError::Unsupported), "{name}") }
        assert_eq!(decode(&d.0.join("missing.png"), small, NEVER).unwrap_err(), DecodeError::Unsupported);
        assert_eq!(decode(&d.0, small, NEVER).unwrap_err(), DecodeError::Locked, "a folder cannot be read");
        for (w, h) in [(0, 0), (-5, 5), (i32::MAX, i32::MAX)] { assert_eq!(decode(&d.0.join("x"), room(w, h), NEVER).unwrap_err(), DecodeError::Unsupported) }
    }
    #[test] fn broken_files_are_errors() {
        let d = Folder::new("broken"); let whole = |f| sample(f, 640, 480, Some(1)).or_else(|| sample(f, 640, 480, None)).unwrap();
        let (png, jpg) = (sample(&GUID_ContainerFormatPng, 640, 480, None).unwrap(), whole(&GUID_ContainerFormatJpeg));
        let mut huge = png.clone(); huge[16..24].copy_from_slice(&[0x7F, 0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0xFF, 0xFF]);
        let mut noise = jpg.clone(); let mut n = 7u32; for b in &mut noise[200..] { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); *b = (n >> 24) as u8 }
        let nested = format!("<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'>{}{}</svg>", "<g>".repeat(200_000), "</g>".repeat(200_000));
        std::thread::scope(|s| for (name, data) in [
            ("header.png", png[..20].to_vec()), ("huge.png", huge), ("header.jpg", jpg[..30].to_vec()),
            ("half.svg", b"<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><rect".to_vec()), ("no size.svg", b"<svg xmlns='http://www.w3.org/2000/svg' width='0' height='0'/>".to_vec()), ("deep.svg", nested.into_bytes()),
            ("cut.pdf", pdf_file(2, false)[..60].to_vec()), ("empty.pdf", vec![]), ("no pages.pdf", pdf_file(0, false)),
        ] { let d = &d; s.spawn(move || {
            let p = d.file(name, &data); let error = if format(&p) == Some(Format::Pdf) { Reader::open(&p, NEVER).err() } else { decode(&p, room(500, 500), NEVER).err() };
            assert!(matches!(error, Some(DecodeError::Damaged | DecodeError::Unsupported)), "{name}: {error:?}")
        }); });
        // Windows may show the upper part of these. Whatever comes back, it is within its bounds.
        for (name, data) in [("noise.jpg", noise), ("cut.jpg", jpg[..jpg.len() / 2].to_vec()), ("cut.png", png[..png.len() / 2].to_vec())] { if let Ok(r) = decode(&d.file(name, &data), room(300, 300), NEVER) { assert!(r.image.w <= 300 && r.image.h <= 300 && r.image.bgra.len() == (r.image.w * r.image.h * 4) as usize) } }
    }
    #[test] fn a_file_that_is_in_use_or_deleted_meanwhile() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = Folder::new("used"); let png = sample(&GUID_ContainerFormatPng, 64, 64, None).unwrap(); let p = d.file("x.png", &png);
        let alone = File::options().read(true).share_mode(0).open(&p).unwrap(); assert_eq!(decode(&p, room(64, 64), NEVER).unwrap_err(), DecodeError::Locked); drop(alone);
        // While the decoder has it, the user can still delete it.
        let f = File::open(&p).unwrap(); let (section, _memory) = Mapped::section(100).unwrap(); let child = spawn(&[raw(&f), raw(&section)], "sleeps").unwrap();
        std::fs::remove_file(&p).unwrap(); drop(child);
    }

    #[test] fn svg() {
        let d = Folder::new("svg"); let svg = |body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='40' height='30'>{body}</svg>");
        let t = Instant::now();
        let r = decode(&d.file("a.svg", svg("<rect width='20' height='30' fill='#f00'/><rect x='30' width='10' height='30' fill='#00f' opacity='.5'/>")), room(800, 800), NEVER).unwrap(); println!("svg: {:?}", t.elapsed());
        assert_eq!((r.full, r.image.w, r.image.h, r.drawing), ((40, 30), 800, 600, true), "a small drawing is shown big");
        assert_eq!([px(&r.image, 200, 300), px(&r.image, 500, 300)], [[0, 0, 255, 255], [0; 4]]); let half = px(&r.image, 700, 300); assert!(half[3].abs_diff(128) < 2 && half[0].abs_diff(128) < 2 && half[2] == 0, "premultiplied: {half:?}");
        let p = d.file("b.svg", svg("")); for (dpi, fixed, want) in [(96, false, (1024, 768)), (144, false, (1536, 1152)), (144, true, (3200, 2400))] { let i = decode(&p, Room { w: 3200, h: 5000, dpi, fixed }, NEVER).unwrap().image; assert_eq!((i.w, i.h), want, "but not without end, unless the user wants it") }
        // A size that is no whole number: nothing is stretched, and there is no line at an edge that does not matter.
        for (w, h, full, left, size) in [(5.1, 9.9, (6, 10), 43, (614, 1024)), (612.0, 791.2, (612, 792), 0, (791, 1024))] {
            let r = decode(&d.file("f.svg", format!("<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}'><rect width='{w}' height='{h}' fill='#f00'/></svg>")), room(5000, 5000), NEVER).unwrap(); assert_eq!((r.full, r.image.w, r.image.h), (full, size.0, size.1));
            let row: Vec<bool> = (0..size.0).map(|x| px(&r.image, x, 500) == [0, 0, 255, 255]).collect(); let clear = |side: &mut dyn Iterator<Item = &bool>| side.take_while(|red| !**red).count();
            let around = (clear(&mut row.iter()), clear(&mut row.iter().rev())); assert!(around.0.abs_diff(left) <= 1 && around.1.abs_diff(left) <= 1, "{around:?}");
            for y in [0, size.1 - 1] { assert_eq!(px(&r.image, size.0 / 2, y), [0, 0, 255, 255], "{y}") }
        }
        // Text needs the fonts of the PC.
        let t = Instant::now(); let r = decode(&d.file("c.svg", svg("<text x='2' y='25' font-size='24' fill='#0f0'>Hm</text>")), room(400, 300), NEVER).unwrap(); println!("svg with text: {:?}", t.elapsed());
        assert!(r.image.bgra.as_chunks::<4>().0.iter().filter(|p| **p == [0, 255, 0, 255]).count() > 300);
        // Files next to it are not read, pictures inside it are.
        let png = sample(&GUID_ContainerFormatPng, 16, 16, None).unwrap(); let next = d.file("x.png", &png);
        let link = |to: &str| svg(&format!("<image width='40' height='30' preserveAspectRatio='none' xlink:href='{to}'/>"));
        for to in ["x.png".to_owned(), next.display().to_string(), format!("file:///{}", next.display().to_string().replace('\\', "/"))] { let r = decode(&d.file("d.svg", link(&to)), room(40, 30), NEVER).unwrap(); assert!(r.image.bgra.iter().all(|b| *b == 0), "{to}") }
        let r = decode(&d.file("e.svg", link(&format!("data:image/png;base64,{}", base64(&png)))), room(40, 30), NEVER).unwrap(); assert_eq!(corners(&r.image), UPRIGHT);
    }
    #[test] fn packed_svg() {
        let d = Folder::new("svgz"); let packed = gzip(b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='3'><rect width='4' height='3' fill='#f00'/></svg>");
        let r = decode(&d.file("a.svgz", &packed), room(40, 30), NEVER).unwrap(); assert_eq!((r.full, r.image.w, r.image.h), ((4, 3), 40, 30)); assert!(r.image.bgra.as_chunks::<4>().0.iter().all(|p| *p == [0, 0, 255, 255]));
        assert_eq!(decode(&d.file("cut.svgz", &packed[..packed.len() / 2]), room(40, 30), NEVER).unwrap_err(), DecodeError::Damaged);
    }
    /// A gzip file whose one block is stored as it is.
    fn gzip(data: &[u8]) -> Vec<u8> {
        let crc = !data.iter().fold(!0u32, |c, b| (0..8).fold(c ^ *b as u32, |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }));
        let n = data.len() as u16;
        [&[0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 0xFF, 1][..], &n.to_le_bytes(), &(!n).to_le_bytes(), data, &crc.to_le_bytes(), &(n as u32).to_le_bytes()].concat()
    }
    fn base64(data: &[u8]) -> String {
        const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        data.chunks(3).map(|c| { let n = c.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - c.len())); (0..4).map(|i| if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }).collect::<String>() }).collect()
    }

    #[test] fn pdf_pages_in_any_order() {
        let d = Folder::new("pdf"); let sizes = [(612, 792), (792, 612), (595, 842), (100, 900), (842, 1191)];
        let p = d.file("a.pdf", pdf_of(&sizes.iter().enumerate().map(|(i, (w, h))| (*w, *h, half(i, *w, *h))).collect::<Vec<_>>(), false));
        let t = Instant::now(); let mut r = Reader::open(&p, NEVER).unwrap(); println!("open: {:?}", t.elapsed());
        assert_eq!(r.sizes().len(), 5); for (is, (w, h)) in r.sizes().iter().zip(sizes) { assert!((is.0 - w as f32 / 0.75).abs() < 0.1 && (is.1 - h as f32 / 0.75).abs() < 0.1, "{is:?} {w} {h}") }
        let child = pid(&r);
        // Also a page that would be stretched, and the same one twice.
        for (page, w, h) in [(3, 100, 900), (0, 306, 396), (4, 842, 1191), (1, 1584, 1224), (2, 300, 77), (0, 306, 396), (0, 1224, 1584)] {
            let t = Instant::now(); let i = r.page(page, w, h, NEVER).unwrap(); println!("page {page}, {w} x {h}: {:?}", t.elapsed());
            assert_eq!((i.w, i.h, i.bgra.len()), (w, h, (w * h * 4) as usize)); assert!(near(px(&i, w / 4, h / 2), CORNERS[page as usize % 3]), "{page}"); assert!(near(px(&i, w * 3 / 4, h / 2), [255; 3]), "{page}");
            let edge = (w / 2 - 2..w / 2 + 2).filter(|x| { let p = px(&i, *x, h / 2); !near(p, [255; 3]) && !near(p, CORNERS[page as usize % 3]) }).count(); assert!(edge <= 1, "drawn sharp, not enlarged");
        }
        // What does not make sense is refused at once, and nothing is lost.
        for (page, w, h) in [(5, 10, 10), (u32::MAX, 10, 10), (0, 0, 10), (0, 10, 0), (0, 16_385, 10), (0, 16_384, 1537), (0, u32::MAX, u32::MAX)] { assert_eq!(r.page(page, w, h, NEVER).unwrap_err(), DecodeError::Damaged, "{page} {w} {h}") }
        assert!(r.page(2, 16_384, 1536, NEVER).is_ok(), "the biggest one"); assert_eq!(pid(&r), child, "all by one child");
        assert_eq!(Reader::open(&d.file("b.pdf", pdf_file(1, true)), NEVER).err(), Some(DecodeError::Locked));
        let p = d.file("c.pdf", pdf_file(10_001, false)); let t = Instant::now(); let mut r = Reader::open(&p, NEVER).unwrap(); println!("open with 10,001 pages: {:?}", t.elapsed()); assert_eq!(r.sizes().len(), 10_000); assert!(near(px(&r.page(9_999, 30, 40, NEVER).unwrap(), 7, 20), CORNERS[0]));
    }
    /// Nobody keeps it open, so even its folder can be renamed, and another program can have it alone.
    #[test] fn a_pdf_can_be_renamed_and_deleted_while_it_is_shown() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = Folder::new("free"); let (old, new) = (d.0.join("old"), d.0.join("new")); std::fs::create_dir(&old).unwrap(); d.file("old/a.pdf", pdf_file(3, false));
        let mut r = Reader::open(&old.join("a.pdf"), NEVER).unwrap(); assert!(r.page(0, 30, 40, NEVER).is_ok());
        std::fs::rename(&old, &new).unwrap(); File::options().read(true).write(true).share_mode(0).open(new.join("a.pdf")).unwrap(); assert!(r.page(1, 30, 40, NEVER).is_ok());
        std::fs::remove_dir_all(&new).unwrap(); assert!(near(px(&r.page(2, 30, 40, NEVER).unwrap(), 7, 20), CORNERS[2]));
        // Only a new child needs it again.
        r.child = None; assert_eq!(r.page(0, 30, 40, NEVER).unwrap_err(), DecodeError::Unsupported);
    }
    /// Another program has written the file again. Its pages would be drawn in the shapes of the old ones, and between them.
    #[test] fn old_and_new_pages_are_never_mixed() {
        let d = Folder::new("again"); let old = pdf_file(3, false); let longer = pdf_file(5, false); let same_length = String::from_utf8(old.clone()).unwrap().replace("1 0 0 rg", "0 0 1 rg").into_bytes(); assert!(same_length.len() == old.len() && same_length != old);
        for new in [longer, same_length] { let p = d.file("a.pdf", &old); let mut r = Reader::open(&p, NEVER).unwrap(); d.file("a.pdf", &new); assert!(near(px(&r.page(0, 30, 40, NEVER).unwrap(), 7, 20), CORNERS[0]), "the child has read it all"); r.child = None; assert!(r.page(0, 30, 40, NEVER).is_err()) }
        // Nothing has changed: a new child goes on.
        let mut r = Reader::open(&d.0.join("a.pdf"), NEVER).unwrap(); r.child = None; assert!(r.page(0, 30, 40, NEVER).is_ok());
    }
    /// Otherwise a page would never come while the PC is busy.
    #[test] fn no_page_waits_for_threads_of_the_lowest_priority() {
        let d = Folder::new("hurry"); let mut r = Reader::with(&d.file("a.pdf", pdf_file(3, false)), "pdf-in-a-hurry", LIMIT, NEVER).unwrap();
        for page in 0..3 { r.page(page, 400, 500, NEVER).unwrap(); }
        assert_eq!(unsafe { r.child.as_ref().unwrap().memory.header().cast::<u32>().add(15).read_volatile() }, 1, "0: never looked, more: such threads");
    }

    /// A `Reader` whose children misbehave in this way.
    fn pretender(d: &Folder, kind: &'static str, limit_ms: u64) -> Result<Reader, DecodeError> { Reader::with(&d.file(&format!("{kind}.pdf"), "%PDF-"), kind, Duration::from_millis(limit_ms), NEVER) }
    fn pid(r: &Reader) -> Option<u32> { r.child.as_ref().map(|c| unsafe { GetProcessId(raw(&c.child.process)) }) }
    /// The child that has drawn it.
    fn drawn_by(r: &mut Reader, page: u32) -> Result<u32, DecodeError> { r.page(page, 10, 20, NEVER).map(|i| { assert_eq!((i.w, i.h, i.bgra.len()), (10, 20, 800)); u32::from_le_bytes(*i.bgra.first_chunk().unwrap()) }) }

    #[test] fn a_page_gets_a_second_try_if_others_came_before_it() {
        let d = Folder::new("second");
        for kind in ["pdf-dies-at-its-second", "pdf-refuses-its-second"] {
            let mut r = pretender(&d, kind, 20_000).unwrap(); let first = pid(&r).unwrap();
            assert_eq!(drawn_by(&mut r, 0), Ok(first)); let second = drawn_by(&mut r, 1).unwrap(); assert_ne!(second, first, "{kind}"); assert_eq!(pid(&r), Some(second)); let third = drawn_by(&mut r, 2).unwrap(); assert!(third != second && third != first, "{kind}");
        }
        // It answers and leaves. The answer counts, and the next page needs a new child.
        let mut r = pretender(&d, "pdf-one-each", 20_000).unwrap(); let all: Vec<u32> = (0..4).map(|p| drawn_by(&mut r, p).unwrap()).collect(); assert!(all.windows(2).all(|p| p[0] != p[1]), "{all:?}");
    }
    #[test] fn a_page_that_kills_its_child_is_tried_once() {
        let d = Folder::new("once");
        for kind in ["pdf-dies", "pdf-too-wide", "pdf-too-low", "pdf-says-nothing"] {
            let mut r = pretender(&d, kind, 20_000).unwrap(); std::fs::remove_file(&r.path).unwrap();
            // A second try would need the file, and say so.
            assert_eq!(drawn_by(&mut r, 0), Err(DecodeError::Damaged), "{kind}"); assert!(r.child.is_none()); assert_eq!(drawn_by(&mut r, 0), Err(DecodeError::Unsupported));
        }
        // The other pages are asked for all the same.
        let mut r = pretender(&d, "pdf-dies", 20_000).unwrap(); for page in 0..3 { assert_eq!(drawn_by(&mut r, page), Err(DecodeError::Damaged)) }
    }
    #[test] fn answers_that_nobody_asked_for_do_no_harm() {
        let d = Folder::new("unasked"); let mut r = pretender(&d, "pdf-unasked", 20_000).unwrap();
        let all: Vec<_> = (0..40).map(|page| drawn_by(&mut r, page % 5)).collect(); assert!(all.iter().all(|r| matches!(r, Ok(_) | Err(DecodeError::Damaged))), "{all:?}"); println!("{} of 40 pages taken", all.iter().filter(|r| r.is_ok()).count());
        for _ in 0..5 { assert_eq!(r.page(0, 9, 20, NEVER).unwrap_err(), DecodeError::Damaged, "of another size") }
        // A second answer to the first page is not taken for the second page.
        let mut r = pretender(&d, "pdf-twice", 20_000).unwrap(); let child = pid(&r).unwrap(); for page in 0..3 { assert_eq!(drawn_by(&mut r, page), Ok(child)); std::thread::sleep(Duration::from_millis(100)) }
    }
    #[test] fn what_a_child_says_about_the_pages_is_checked() {
        let d = Folder::new("claims");
        for kind in ["pdf-empty", "pdf-endless", "pdf-too-long", "crashes"] { assert_eq!(pretender(&d, kind, 20_000).err(), Some(DecodeError::Damaged), "{kind}") }
        const A4: (f32, f32) = (793.7, 1122.5); assert_eq!(pretender(&d, "pdf-odd-sizes", 20_000).unwrap().sizes()[4..], [(100.0, 200.0), A4, A4, A4, A4, A4, (1.0, 20_000.0)]);
    }
    #[test] fn after_many_pages_a_new_child_goes_on() {
        let d = Folder::new("long"); let mut r = pretender(&d, "pdf-long", 20_000).unwrap(); let first = drawn_by(&mut r, 0).unwrap(); r.child.as_mut().unwrap().drawn = MOST_DRAWN - 2;
        let all: Vec<u32> = (1..5).map(|p| drawn_by(&mut r, p).unwrap()).collect(); assert_eq!(all[..2], [first; 2]); assert!(all[2] != first && all[2] == all[3], "{first} {all:?}");
    }
    #[test] fn a_reader_does_not_wait_for_ever() {
        let d = Folder::new("stalls"); let gone = |p: OwnedHandle| assert_eq!(unsafe { WaitForSingleObject(raw(&p), 5000) }, WAIT_OBJECT_0, "its process is still there"); let process = |r: &Reader| for_child(raw(&r.child.as_ref().unwrap().child.process)).unwrap();
        let t = Instant::now(); assert_eq!(pretender(&d, "sleeps", 300).err(), Some(DecodeError::TimedOut)); assert!((300..5000).contains(&t.elapsed().as_millis()));
        // Too slow, and no longer wanted.
        for (kind, good) in [("pdf-stalls", 0), ("pdf-stalls-at-its-second", 1)] {
            let mut r = pretender(&d, kind, 20_000).unwrap(); for page in 0..good { assert!(drawn_by(&mut r, page).is_ok()) }
            // Without the file, a second try would be another error.
            std::fs::remove_file(&r.path).unwrap(); r.limit = Duration::from_millis(300); let p = process(&r); let t = Instant::now(); assert_eq!(drawn_by(&mut r, good), Err(DecodeError::TimedOut), "{kind}"); assert!((300..5000).contains(&t.elapsed().as_millis())); assert!(r.child.is_none()); gone(p);
        }
        let mut r = pretender(&d, "pdf-stalls", 60_000).unwrap(); let p = process(&r); let t = Instant::now(); assert_eq!(r.page(0, 10, 20, &|| t.elapsed().as_millis() > 100).unwrap_err(), DecodeError::TimedOut); assert!(t.elapsed().as_secs() < 5); gone(p);
        let t = Instant::now(); assert_eq!(Reader::with(&r.path, "sleeps", LIMIT, &|| t.elapsed().as_millis() > 100).err(), Some(DecodeError::TimedOut)); assert!(t.elapsed().as_secs() < 5); assert_eq!(Reader::with(&r.path, "sleeps", LIMIT, &|| true).err(), Some(DecodeError::TimedOut));
        // The window is closed: the child waits for the next page, and must go.
        let r = pretender(&d, "pdf-long", 20_000).unwrap(); let p = process(&r); assert_eq!(unsafe { WaitForSingleObject(raw(&p), 100) }, WAIT_TIMEOUT); drop(r); gone(p);
    }
    /// Counted in a process of its own, because all tests share one.
    #[test] fn nothing_is_left_behind() { in_own_process("decode::tests::nothing_is_left_behind_here", &Folder::new("left").file("a.pdf", pdf_file(2, false))) }
    #[test] #[ignore = "started by the test before it"] fn nothing_is_left_behind_here() {
        let Some(file) = std::env::var_os("MBW_TEST_FILE") else { return }; let file = Path::new(&file);
        let round = || {
            let mut r = Reader::open(file, NEVER).unwrap(); r.page(1, 50, 60, NEVER).unwrap(); drop(r);
            for kind in ["pdf-dies", "pdf-stalls", "pdf-empty", "pdf-one-each"] { if let Ok(mut r) = Reader::with(file, kind, Duration::from_millis(1500), NEVER) { let t = Instant::now(); for p in 0..2 { let _ = r.page(p, 10, 20, &|| t.elapsed().as_millis() > 40); } } }
            let _ = run(&File::open(file).unwrap(), "lies", room(100, 100), LIMIT, NEVER);
        };
        round(); let before = open_things(); for _ in 0..4 { round() } let after = open_things(); println!("{before:?} {after:?}");
        assert!(after.0 <= before.0 + 3, "handles: {before:?} {after:?}"); assert_eq!(after.1, before.1, "sections in our memory");
    }
    /// Handles of this process, and views of big sections in its memory.
    fn open_things() -> (u32, usize) {
        let (mut handles, mut views, mut at) = (0, 0, 0usize); unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut handles).unwrap() }
        let mut m = MEMORY_BASIC_INFORMATION::default(); while unsafe { VirtualQuery(Some(at as _), &mut m, size_of_val(&m)) } != 0 { if m.Type == MEM_MAPPED && m.Protect == PAGE_READWRITE && m.RegionSize >= MOST_BYTES { views += 1 } at = m.BaseAddress as usize + m.RegionSize }
        (handles, views)
    }

    /// `run` with a child that misbehaves.
    fn bad(kind: &str, limit_ms: u64, cancelled: &dyn Fn() -> bool) -> Result<Decoded, DecodeError> { run(&File::open(launch::own_exe()).unwrap(), kind, room(100, 100), Duration::from_millis(limit_ms), cancelled) }
    #[test] fn a_child_that_sleeps_is_ended() {
        let t = Instant::now(); assert_eq!(bad("sleeps", 400, NEVER).unwrap_err(), DecodeError::TimedOut); assert!((400..5000).contains(&t.elapsed().as_millis()));
        let t = Instant::now(); assert_eq!(bad("sleeps", 60_000, &|| t.elapsed().as_millis() > 100).unwrap_err(), DecodeError::TimedOut); assert!(t.elapsed().as_secs() < 5);
        assert_eq!(bad("sleeps", 60_000, &|| true).unwrap_err(), DecodeError::TimedOut);
        // Its process is really gone, not only forgotten.
        let (section, _memory) = Mapped::section(100).unwrap();
        let c = spawn(&[raw(&section), raw(&section)], "sleeps").unwrap(); let p = for_child(raw(&c.process)).unwrap(); assert_eq!(unsafe { WaitForSingleObject(raw(&p), 100) }, WAIT_TIMEOUT);
        drop(c); assert_eq!(unsafe { WaitForSingleObject(raw(&p), 5000) }, WAIT_OBJECT_0);
    }
    #[test] fn a_child_that_lies_or_dies_is_not_believed() { for kind in ["lies", "of no size", "crashes", "eats"] { assert_eq!(bad(kind, 20_000, NEVER).unwrap_err(), DecodeError::Damaged, "{kind}") } }
    #[test] fn the_child_can_do_nothing_but_decode() { assert_eq!(bad("snoops", 20_000, NEVER).unwrap().full.0, 1); assert!(!launch::own_exe().with_file_name("mbw-decoder-was-here").exists()) }
    /// The helper that decodes is started by the engine. If that runs as administrator, Windows gives the helper a token which only administrators may change [measured: these rules].
    /// In 0.1.1 no decoder could start there, and every picture and PDF was only a small card. The rules are set in a process of its own, because all tests share one.
    #[test] fn helpers_of_an_administrator_can_decode() {
        let d = Folder::new("admin"); d.file("a.png", sample(&GUID_ContainerFormatPng, 60, 40, None).unwrap()); in_own_process("decode::tests::with_the_token_of_a_helper", &d.file("a.pdf", pdf_file(2, false)));
    }
    #[test] #[ignore = "started by the test before it"] fn with_the_token_of_a_helper() {
        use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        let Some(file) = std::env::var_os("MBW_TEST_FILE") else { return };
        let open = |access: TOKEN_ACCESS_MASK| unsafe { let mut t = HANDLE::default(); OpenProcessToken(GetCurrentProcess(), access, &mut t).map(|()| own(t)) };
        unsafe {
            let (token, mut rules) = (open(TOKEN_ACCESS_MASK(windows::Win32::Storage::FileSystem::WRITE_DAC.0)).unwrap(), PSECURITY_DESCRIPTOR::default());
            ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("D:(A;;0xf01ff;;;BA)(A;;0xf01ff;;;SY)(A;;CCDCLCSWRPRC;;;AU)"), SDDL_REVISION_1, &mut rules, None).unwrap();
            SetKernelObjectSecurity(raw(&token), DACL_SECURITY_INFORMATION, rules).unwrap();
        }
        assert!(open(TOKEN_ADJUST_DEFAULT).is_err(), "as in the installed app"); assert!(open(TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY).is_ok());
        let file = Path::new(&file); let mut r = Reader::open(file, NEVER).unwrap(); assert_eq!(r.sizes().len(), 2); for page in [1, 0] { assert!(near(px(&r.page(page, 300, 400, NEVER).unwrap(), 70, 200), CORNERS[page as usize])) }
        assert_eq!(corners(&decode(&file.with_file_name("a.png"), room(30, 30), NEVER).unwrap().image), UPRIGHT);
    }
    #[test] fn a_child_without_sense_in_its_arguments_ends() {
        for args in [["", "", "", ""], ["x", "1", "png", "0"], ["1", "1", "png", "-1"], ["0", "0", "svg", "0"], ["0", "0", "pdf", "0,0"]] { assert_eq!(child(args), 2) }
        // With a section that is really there, only the last one is wrong.
        let (section, memory) = Mapped::section(100).unwrap(); let section = (raw(&section).0 as usize).to_string();
        for (kind, events) in [(PDF, "0"), (PDF, ""), (PDF, "8"), (PDF, "8,"), (PDF, "8,x"), (PDF, "8,9,10"), (PICTURE, "8,9"), (SVG, "1"), (SVG, "")] { assert_eq!(child(["0", &section, kind, events]), 2, "{kind} {events}") }
        assert_eq!(unsafe { memory.header().read_volatile() }, Header::default());
    }

    /// Text and drawings, as in a report.
    fn report(pages: usize) -> Vec<u8> {
        let page = |n: usize| {
            let mut s = "BT /F1 10 Tf 0 g\n".to_owned();
            for i in 0..42 { s += &format!("1 0 0 1 50 {} Tm (Page {n}, line {i}: The quick brown fox jumps over the lazy dog, 0123456789, and then it does so once more.) Tj\n", 800 - i * 13) }
            s += "ET\n"; let mut x = n as u32 + 1; let mut any = |most: u32| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 8) % most };
            for _ in 0..60 { s += &format!("0.{} 0.{} 0.{} rg 0.{} G 0.{} w {} {} m {} {} {} {} {} {} c {} {} l b\n", any(9), any(9), any(9), any(9), 1 + any(9), 50 + any(490), 40 + any(200), 50 + any(490), 40 + any(200), 50 + any(490), 40 + any(200), 50 + any(490), 40 + any(200), 50 + any(490), 40 + any(200)) }
            (595, 842, s)
        };
        pdf_of(&(0..pages).map(page).collect::<Vec<_>>(), false)
    }
    /// For DESIGN. Release build, and only while the PC has nothing else to do.
    #[test] #[ignore = "takes a while"] fn how_long_pdf_pages_take() {
        let d = Folder::new("time"); let p = d.file("a.pdf", report(400)); let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0; let middle = |mut v: Vec<f64>| { v.sort_by(f64::total_cmp); (v[v.len() / 2], v[v.len() - 1]) };
        for (w, h) in [(895, 1261), (1360, 1907)] {
            let (mut open, mut first, mut next) = (vec![], vec![], vec![]);
            for _ in 0..7 { let t = Instant::now(); let mut r = Reader::open(&p, NEVER).unwrap(); open.push(ms(t)); r.page(0, w, h, NEVER).unwrap(); first.push(ms(t)); for page in 1..6 { let t = Instant::now(); r.page(page, w, h, NEVER).unwrap(); next.push(ms(t)) } }
            println!("{w} x {h}: middle and worst, in ms: open {:.0?}, to the first page {:.0?}, each further page {:.0?}", middle(open), middle(first), middle(next));
        }
        // Memory of one child, which stays for `MOST_DRAWN` pages.
        let mut r = Reader::open(&p, NEVER).unwrap(); let t = Instant::now(); let mut memory = vec![];
        for page in 0..400 { r.page(page, 1360, 1907, NEVER).unwrap(); if page % 57 == 0 { memory.push(private_bytes(&r) >> 20) } } println!("400 pages in {:.0} ms, MB of its memory: {memory:?}", ms(t));
    }
    fn private_bytes(r: &Reader) -> usize {
        use windows::Win32::System::ProcessStatus::*;
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default(); unsafe { GetProcessMemoryInfo(raw(&r.child.as_ref().unwrap().child.process), (&raw mut m).cast(), size_of_val(&m) as u32).unwrap() } m.PrivateUsage
    }
}
