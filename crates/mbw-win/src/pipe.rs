//! JSON lines over a named pipe that only this user, administrators and the system can open.
use crate::launch::{is_elevated, own, raw};
use crate::wide;
use mbw_core::proto::MAX_LINE;
use serde::{Serialize, de::DeserializeOwned};
use std::collections::HashMap;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::OwnedHandle;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SetKernelObjectSecurity};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::*;
use windows::Win32::System::Pipes::*;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::*;
use windows::core::{Error, PCWSTR, Result};

/// Connections at one time.
const PLACES: u32 = 8;
/// Lines that may wait for a client that does not read.
const QUEUE: usize = 64;
/// A new client must have sent its first line after this time.
const HELLO: Duration = Duration::from_secs(2);
/// What is still queued when a connection is closed has this long to be read.
const LAST_LINES: Duration = Duration::from_secs(1);
/// Read, write and query, but not `FILE_CREATE_PIPE_INSTANCE`: whoever may do that could pretend to be the engine.
const CLIENT: u32 = 0x12019b;

pub type ConnId = u32;
#[derive(Debug)]
pub struct PipeEvent<M> { pub id: ConnId, pub what: What<M>, pub ack: Ack }
#[derive(Debug)]
pub enum What<M> { Open { pid: u32 }, Msg(M), Closed }
/// Drop it when the event has been handled. Only then does this connection read its next line, or its place become free for a new one.
/// So a client that floods us has at most one event in our mailbox and slows down only itself.
#[derive(Debug)]
pub struct Ack(#[allow(dead_code)] SyncSender<()>);

fn name() -> Result<String> {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session)? };
    Ok(format!(r"\\.\pipe\MacButWindows.{session}"))
}

/// Stays set once it has been set.
struct Event(OwnedHandle);
impl Event {
    fn new() -> Result<Event> { Ok(Event(own(unsafe { CreateEventW(None, true, false, None)? }))) }
    fn set(&self) { let _ = unsafe { SetEvent(raw(&self.0)) }; }
    fn is_set(&self) -> bool { unsafe { WaitForSingleObject(raw(&self.0), 0) == WAIT_OBJECT_0 } }
}

/// Our end of one connection, shared by its reader and its writer.
/// Every operation is overlapped: otherwise a write would hang for as long as the other thread waits in a read (DESIGN 1.2).
struct Link {
    pipe: Arc<OwnedHandle>,
    /// This connection has ended.
    stop: Event,
    /// The whole server or client has ended.
    stop_all: Arc<Event>,
    /// Set by us: only what is queued may still go out.
    closing: OnceLock<Instant>,
}
impl Link {
    fn new(pipe: Arc<OwnedHandle>, stop_all: Arc<Event>) -> Result<Link> { Ok(Link { pipe, stop: Event::new()?, stop_all, closing: OnceLock::new() }) }
    /// Runs one operation to its end and gives the number of bytes. None: it failed, the connection has ended, or `give_up`, asked every 50 ms, said so.
    /// In every case Windows has finished with the buffer when this returns.
    fn run(&self, start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> Result<()>, give_up: Option<&dyn Fn() -> bool>) -> Option<usize> {
        let done = Event::new().ok()?;
        let pipe = raw(&self.pipe);
        let mut o = OVERLAPPED { hEvent: raw(&done.0), ..Default::default() };
        let o = &raw mut o;
        if let Err(e) = start(pipe, o) && e != ERROR_IO_PENDING.into() { return None }
        // The end comes first: a client that never stops sending always has something ready.
        let any = [raw(&self.stop.0), raw(&self.stop_all.0), raw(&done.0)];
        const DONE: u32 = WAIT_OBJECT_0.0 + 2;
        let ended = loop {
            match unsafe { WaitForMultipleObjects(&any, false, if give_up.is_some() { 50 } else { INFINITE }) } {
                WAIT_EVENT(DONE) => break false,
                WAIT_TIMEOUT if !give_up.is_some_and(|f| f()) => {}
                _ => { let _ = unsafe { CancelIoEx(pipe, Some(o)) }; break true }
            }
        };
        let mut n = 0;
        let r = unsafe { GetOverlappedResult(pipe, o, &mut n, true) }; // waits only for the moment a cancelled operation takes to end
        (r.is_ok() && !ended).then_some(n as usize)
    }
    fn wait_for_client(&self) -> bool {
        let mut there = false;
        // `NO_DATA`: it was here and has gone again. What it wrote can still be read.
        let r = self.run(|p, o| unsafe { ConnectNamedPipe(p, Some(o)) }.inspect_err(|e| there = [ERROR_PIPE_CONNECTED, ERROR_NO_DATA].iter().any(|x| *e == (*x).into())), None);
        r.is_some() || there
    }
    fn read(&self, buf: &mut [u8], until: Option<Instant>) -> Option<usize> {
        let late = || until.is_some_and(|t| Instant::now() >= t);
        self.run(|p, o| unsafe { ReadFile(p, Some(buf), None, Some(o)) }, until.is_some().then_some(&late))
    }
    fn write(&self, line: &[u8]) -> bool { !self.is_late() && self.run(|p, o| unsafe { WriteFile(p, Some(line), None, Some(o)) }, Some(&|| self.is_late())) == Some(line.len()) }
    fn is_late(&self) -> bool { self.closing.get().is_some_and(|t| t.elapsed() > LAST_LINES) }
    /// The writer's thread: ends the connection when nobody can queue anything more, or when a write fails.
    fn write_all(&self, queue: Receiver<Vec<u8>>) {
        for line in queue { if !self.write(&line) { break } }
        self.stop.set();
    }
}

/// Cuts the stream into lines.
struct Lines { buf: Vec<u8>, len: usize }
impl Lines {
    fn new() -> Lines { Lines { buf: vec![0; MAX_LINE], len: 0 } }
    /// None: the connection has ended, `until` has passed, or the line is too long or is not an `M`.
    fn next<M: DeserializeOwned>(&mut self, link: &Link, until: Option<Instant>) -> Option<M> {
        let mut seen = 0;
        loop {
            if link.stop.is_set() { return None }
            if let Some(i) = self.buf[seen..self.len].iter().position(|b| *b == b'\n') {
                let end = seen + i;
                let m = serde_json::from_slice(&self.buf[..end]).ok();
                self.buf.copy_within(end + 1..self.len, 0);
                self.len -= end + 1;
                return m;
            }
            if self.len == MAX_LINE { return None }
            seen = self.len;
            self.len += link.read(&mut self.buf[seen..], until)?;
        }
    }
}
fn line<T: Serialize>(m: &T) -> Option<Vec<u8>> {
    let mut v = serde_json::to_vec(m).ok()?;
    v.push(b'\n');
    (v.len() <= MAX_LINE).then_some(v)
}

struct Conn { queue: SyncSender<Vec<u8>>, link: Arc<Link> }
struct Inner { conns: Mutex<HashMap<ConnId, Conn>>, next: AtomicU32, stop_all: Arc<Event> }
impl Inner { fn conns(&self) -> MutexGuard<'_, HashMap<ConnId, Conn>> { self.conns.lock().unwrap_or_else(PoisonError::into_inner) } }

/// Dropping it closes every connection.
pub struct Server { inner: Arc<Inner> }
impl Server {
    /// `on` runs on pipe threads. A connection is closed when a line is too long or does not parse, when its first line takes longer than 2 s,
    /// and when 64 unread answers have piled up. At most 8 connections; more are refused.
    pub fn start<M: DeserializeOwned + Send + 'static>(user_sid: &str, on: impl Fn(PipeEvent<M>) + Send + Sync + 'static) -> Result<Server> { Server::start_at(&name()?, user_sid, on) }
    fn start_at<M: DeserializeOwned + Send + 'static>(name: &str, user_sid: &str, on: impl Fn(PipeEvent<M>) + Send + Sync + 'static) -> Result<Server> {
        // An engine that has just ended may need a moment to let go of the name.
        let end = Instant::now() + Duration::from_secs(1);
        let pipes = loop {
            match instances(name, user_sid) { Err(e) if e == ERROR_ACCESS_DENIED.into() && Instant::now() < end => std::thread::sleep(Duration::from_millis(50)), r => break r? }
        };
        let inner = Arc::new(Inner { conns: Mutex::default(), next: AtomicU32::new(1), stop_all: Arc::new(Event::new()?) });
        let server = Server { inner: inner.clone() };
        let on = Arc::new(on);
        for pipe in pipes {
            let (inner, on, pipe) = (inner.clone(), on.clone(), Arc::new(pipe));
            std::thread::Builder::new().name("pipe".into()).spawn(move || while !inner.stop_all.is_set() { serve(&inner, &pipe, &*on) }).map_err(|_| Error::from(ERROR_NOT_ENOUGH_MEMORY))?;
        }
        Ok(server)
    }
    /// Queues and returns. False: the connection is gone.
    pub fn send<T: Serialize>(&self, id: ConnId, m: &T) -> bool {
        let Some(line) = line(m) else { return false };
        let mut conns = self.inner.conns();
        let Some(c) = conns.get(&id) else { return false };
        if c.queue.try_send(line).is_ok() { return true }
        c.link.stop.set();
        conns.remove(&id);
        false
    }
    /// After everything queued has been written, 1 s at most. `Closed` follows.
    pub fn close(&self, id: ConnId) {
        // Without a sender the writer ends after the last line, and with it the reader.
        if let Some(c) = self.inner.conns().remove(&id) { let _ = c.link.closing.set(Instant::now()); }
    }
}
impl Drop for Server { fn drop(&mut self) { self.inner.stop_all.set(); } }

/// All places at once. Fails with access denied if somebody else owns the name.
fn instances(name: &str, user_sid: &str) -> Result<Vec<OwnedHandle>> {
    // Under the final rules a program without administrator rights may not add a place, and that includes ourselves. So we make all of them first and
    // then take that right away. Nobody can slip in between without us noticing: there is room for 8, and we need all 8.
    let first = Descriptor::new(user_sid, if is_elevated() { CLIENT } else { CLIENT | FILE_CREATE_PIPE_INSTANCE.0 })?;
    let rules = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: first.0.0, bInheritHandle: false.into() };
    let name = wide(name);
    let pipes = (0..PLACES).map(|i| unsafe {
        let mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if i == 0 { FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAGS_AND_ATTRIBUTES(WRITE_DAC.0) } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
        // Without an output buffer a write lasts until the client has read it, so nothing is lost when we disconnect right after it.
        let h = CreateNamedPipeW(PCWSTR(name.as_ptr()), mode, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, PLACES, 0, 4096, 0, Some(&rules));
        if h.is_invalid() { Err(Error::from_thread()) } else { Ok(own(h)) }
    }).collect::<Result<Vec<_>>>()?;
    let last = Descriptor::new(user_sid, CLIENT)?;
    unsafe { SetKernelObjectSecurity(raw(&pipes[0]), DACL_SECURITY_INFORMATION, last.0)? }; // holds for all of them
    Ok(pipes)
}
struct Descriptor(PSECURITY_DESCRIPTOR);
impl Descriptor {
    fn new(user_sid: &str, rights: u32) -> Result<Descriptor> {
        let text = wide(&format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;{rights:#x};;;{user_sid})S:(ML;;NW;;;ME)"));
        let mut d = Descriptor(PSECURITY_DESCRIPTOR::default());
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(text.as_ptr()), SDDL_REVISION_1, &mut d.0, None)? };
        Ok(d)
    }
}
impl Drop for Descriptor { fn drop(&mut self) { unsafe { LocalFree(Some(HLOCAL(self.0.0))) }; } }

/// One client in one place, from its arrival until its place is free again.
fn serve<M: DeserializeOwned>(inner: &Inner, pipe: &Arc<OwnedHandle>, on: &impl Fn(PipeEvent<M>)) {
    let Some(link) = Link::new(pipe.clone(), inner.stop_all.clone()).ok().filter(Link::wait_for_client).map(Arc::new) else {
        let _ = unsafe { DisconnectNamedPipe(raw(pipe)) };
        std::thread::sleep(Duration::from_millis(100)); // in case it goes on failing
        return;
    };
    let id = inner.next.fetch_add(1, Relaxed);
    let tell = |what| {
        let (ack, handled) = sync_channel(0);
        on(PipeEvent { id, what, ack: Ack(ack) });
        while handled.recv_timeout(Duration::from_millis(100)) == Err(RecvTimeoutError::Timeout) && !inner.stop_all.is_set() {}
    };
    let (queue, waiting) = sync_channel(QUEUE);
    let writer = { let link = link.clone(); std::thread::Builder::new().name("pipe".into()).spawn(move || link.write_all(waiting)) };
    if let Ok(writer) = writer {
        inner.conns().insert(id, Conn { queue, link: link.clone() });
        let mut pid = 0;
        let _ = unsafe { GetNamedPipeClientProcessId(raw(pipe), &mut pid) };
        tell(What::Open { pid });
        let mut lines = Lines::new();
        let mut until = Some(Instant::now() + HELLO);
        while let Some(m) = lines.next(&link, until.take()) {
            if link.closing.get().is_none() { tell(What::Msg(m)) }
        }
        inner.conns().remove(&id);
        link.stop.set();
        let _ = writer.join();
    }
    let _ = unsafe { DisconnectNamedPipe(raw(pipe)) };
    tell(What::Closed);
}

/// Dropping it sends what is queued, for 1 s at most, and closes the connection.
pub struct Client { queue: Option<SyncSender<Vec<u8>>>, link: Arc<Link>, writer: Option<JoinHandle<()>> }
impl Client {
    /// `on(None)` once when the engine goes away.
    pub fn connect<M: DeserializeOwned + Send + 'static>(on: impl Fn(Option<M>) + Send + 'static) -> Result<Client> { Client::connect_to(&name()?, on) }
    fn connect_to<M: DeserializeOwned + Send + 'static>(name: &str, on: impl Fn(Option<M>) + Send + 'static) -> Result<Client> {
        let failed = |e: std::io::Error| Error::from(WIN32_ERROR(e.raw_os_error().unwrap_or(0) as u32));
        let end = Instant::now() + Duration::from_secs(2);
        let file = loop {
            // Whoever answers may learn who we are, but not act with our rights. It matters for the installer, which is an administrator.
            match std::fs::OpenOptions::new().access_mode(CLIENT).custom_flags(FILE_FLAG_OVERLAPPED.0).security_qos_flags(SECURITY_IDENTIFICATION.0).open(name) {
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                r => break r.map_err(failed)?,
            }
        };
        let link = Arc::new(Link::new(Arc::new(file.into()), Arc::new(Event::new()?))?);
        let (queue, waiting) = sync_channel(QUEUE);
        let writer = { let link = link.clone(); std::thread::Builder::new().name("pipe".into()).spawn(move || link.write_all(waiting)).map_err(failed)? };
        let client = Client { queue: Some(queue), link: link.clone(), writer: Some(writer) };
        std::thread::Builder::new().name("pipe".into()).spawn(move || {
            let mut lines = Lines::new();
            while let Some(m) = lines.next(&link, None) { on(Some(m)) }
            link.stop.set();
            if link.closing.get().is_none() { on(None) }
        }).map_err(failed)?;
        Ok(client)
    }
    /// Queues and returns. False: the connection is gone, or 64 messages behind.
    pub fn send<T: Serialize>(&self, m: &T) -> bool { !self.link.stop.is_set() && line(m).is_some_and(|l| self.queue.as_ref().is_some_and(|q| q.try_send(l).is_ok())) }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.link.closing.set(Instant::now());
        self.queue = None;
        if let Some(w) = self.writer.take() { let _ = w.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mbw_core::config::Config;
    use mbw_core::proto::{BUILD, FromEngine, Role, ToEngine};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::sync::mpsc::{Sender, channel};

    const SOON: Duration = Duration::from_secs(5);
    const HI: ToEngine = ToEngine::Hello { build: BUILD, role: Role::Settings };
    type Events = Receiver<PipeEvent<ToEngine>>;

    /// Never the real name: the app may be running.
    fn test_name(test: &str) -> String { format!(r"\\.\pipe\mbw-test-{test}-{}", std::process::id()) }
    fn sid() -> String { crate::launch::DesktopUser::find().unwrap().sid }
    fn server(test: &str) -> (Server, Events, String) {
        let (tx, rx) = channel(); let tx = Mutex::new(tx); let name = test_name(test);
        (Server::start_at(&name, &sid(), move |e| { let _ = tx.lock().unwrap().send(e); }).unwrap(), rx, name)
    }
    fn client(name: &str) -> (Client, Receiver<Option<FromEngine>>) { let (tx, rx) = channel(); (Client::connect_to(name, move |m| { let _ = tx.send(m); }).unwrap(), rx) }
    /// A client that keeps no rules.
    fn plain(name: &str) -> std::io::Result<File> { std::fs::OpenOptions::new().access_mode(CLIENT).open(name) }
    fn next(e: &Events) -> (ConnId, What<ToEngine>) { let e = e.recv_timeout(SOON).unwrap(); (e.id, e.what) }
    fn opened(e: &Events) -> ConnId { match next(e) { (id, What::Open { pid }) => { assert_eq!(pid, std::process::id()); id } x => panic!("{x:?}") } }
    fn msg(e: &Events) -> ToEngine { match next(e).1 { What::Msg(m) => m, x => panic!("{x:?}") } }
    fn closed(e: &Events, id: ConnId) { match next(e) { (i, What::Closed) if i == id => {} x => panic!("{x:?}") } }

    fn rules_of(f: File) -> String {
        let f = f.into();
        use windows::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT};
        let what = DACL_SECURITY_INFORMATION | windows::Win32::Security::LABEL_SECURITY_INFORMATION;
        let (mut d, mut text) = (Descriptor(PSECURITY_DESCRIPTOR::default()), windows::core::PWSTR::null());
        unsafe {
            GetSecurityInfo(raw(&f), SE_KERNEL_OBJECT, what, None, None, None, None, Some(&mut d.0)).ok().unwrap();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(d.0, SDDL_REVISION_1, what, &mut text, None).unwrap();
            text.to_string().unwrap().replace("S:AI(", "S:(") // a remark about inheritance that Windows adds
        }
    }

    #[test] fn one_name_per_session() { assert!(name().unwrap().strip_prefix(r"\\.\pipe\MacButWindows.").unwrap().parse::<u32>().is_ok()); }
    #[test] fn can_be_shared_between_threads() { fn yes<T: Send + Sync>() {} yes::<Server>(); yes::<Client>(); yes::<PipeEvent<ToEngine>>(); }
    #[test] fn both_ways_at_once() {
        let (s, events, name) = server("both"); let (c, answers) = client(&name);
        let id = opened(&events);
        let state = FromEngine::Rejected(mbw_core::config::ConfigError::UnsafeToggle);
        for _ in 0..200 { // both readers are waiting while the other side writes
            assert!(c.send(&ToEngine::SetConfig(Config::default()))); assert_eq!(msg(&events), ToEngine::SetConfig(Config::default()));
            assert!(s.send(id, &state)); assert_eq!(answers.recv_timeout(SOON), Ok(Some(state)));
        }
        drop(s);
        assert_eq!(answers.recv_timeout(SOON), Ok(None));
        assert!(answers.recv_timeout(SOON).is_err()); // None comes once, then the callback is gone
        assert!(!c.send(&ToEngine::GetState));
    }
    #[test] fn another_build_is_answered_and_closed() {
        let (s, events, name) = server("build"); let (c, answers) = client(&name);
        c.send(&ToEngine::Hello { build: BUILD + 1, role: Role::Settings });
        let id = opened(&events);
        assert!(matches!(msg(&events), ToEngine::Hello { build, .. } if build != BUILD));
        s.send(id, &FromEngine::WrongBuild { running: BUILD }); s.close(id);
        assert!(!s.send(id, &FromEngine::CloseAll));
        assert_eq!(answers.recv_timeout(SOON), Ok(Some(FromEngine::WrongBuild { running: BUILD })));
        assert_eq!(answers.recv_timeout(SOON), Ok(None));
        closed(&events, id);
    }
    #[test] fn bad_lines_close_the_connection() {
        let (_s, events, name) = server("bad");
        let long = [vec![b' '; MAX_LINE], b"\"Quit\"\n".to_vec()].concat();
        for bad in [&b"{oops\n"[..], b"\n", b"\"NoSuchThing\"\n", b"\xff\xfe\n", &long] {
            let mut f = plain(&name).unwrap(); let id = opened(&events);
            f.write_all(b"\"GetState\"\n").unwrap(); assert_eq!(msg(&events), ToEngine::GetState);
            let _ = f.write_all(bad);
            closed(&events, id);
            assert!(f.write_all(b"\"Quit\"\n").is_err());
        }
        // The longest line that is allowed, in small pieces, and two lines in one piece.
        let mut f = plain(&name).unwrap(); let id = opened(&events);
        let ok = [vec![b' '; MAX_LINE - 7], b"\"Quit\"\n".to_vec()].concat();
        for part in ok.chunks(1000) { f.write_all(part).unwrap(); }
        assert_eq!(msg(&events), ToEngine::Quit);
        f.write_all(b"\"GetState\"\r\n\"Quit\"\n").unwrap(); assert_eq!((msg(&events), msg(&events)), (ToEngine::GetState, ToEngine::Quit));
        drop(f); closed(&events, id);
    }
    #[test] fn a_silent_client_is_thrown_out() {
        let (_s, events, name) = server("silent");
        let f = plain(&name).unwrap(); let silent = opened(&events); let start = Instant::now();
        let mut g = plain(&name).unwrap(); let slow = opened(&events);
        std::thread::spawn(move || while g.write_all(b" ").is_ok() { std::thread::sleep(Duration::from_millis(100)) }); // always something, never a line
        let mut gone = [next(&events).0, next(&events).0]; gone.sort();
        assert_eq!(gone, [silent, slow]);
        assert!(start.elapsed() > Duration::from_millis(1900) && start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
        drop(f);
        // Once it has spoken it may be silent for as long as it likes.
        let mut f = plain(&name).unwrap(); let _ = opened(&events);
        f.write_all(b"\"GetState\"\n").unwrap(); let _ = msg(&events);
        assert!(events.recv_timeout(Duration::from_millis(2500)).is_err());
    }
    #[test] fn a_client_that_does_not_read_is_thrown_out() {
        let (s, events, name) = server("deaf");
        let mut f = plain(&name).unwrap(); let id = opened(&events);
        f.write_all(b"\"GetState\"\n").unwrap(); let _ = msg(&events);
        let n = (0..1000).take_while(|_| s.send(id, &FromEngine::CloseAll)).count();
        assert!((QUEUE..=QUEUE + 1).contains(&n), "{n}");
        closed(&events, id);
        // Even one that never stops talking.
        let mut f = plain(&name).unwrap(); let id = opened(&events);
        std::thread::spawn(move || while f.write_all(&b"\"GetState\"\n".repeat(50)).is_ok() {});
        while s.send(id, &FromEngine::CloseAll) {}
        assert!((0..2000).any(|_| matches!(next(&events), (i, What::Closed) if i == id)));
    }
    #[test] fn closing_lets_the_last_lines_out() {
        let (s, events, name) = server("close");
        let mut f = plain(&name).unwrap(); let id = opened(&events);
        for _ in 0..20 { assert!(s.send(id, &FromEngine::CloseAll)); }
        s.close(id);
        std::thread::sleep(Duration::from_millis(300));
        let mut all = String::new(); let _ = f.read_to_string(&mut all);
        assert_eq!(all, "\"CloseAll\"\n".repeat(20)); closed(&events, id);
        // It has one second to read them.
        let _f = plain(&name).unwrap(); let id = opened(&events);
        s.send(id, &FromEngine::CloseAll); let start = Instant::now(); s.close(id); closed(&events, id);
        assert!(start.elapsed() > Duration::from_millis(900) && start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    }
    #[test] fn a_leaving_client_sends_what_is_queued() {
        let (_s, events, name) = server("leave"); let (c, _answers) = client(&name);
        c.send(&HI); for _ in 0..30 { assert!(c.send(&ToEngine::SetConfig(Config::default()))); } c.send(&ToEngine::Quit);
        std::thread::spawn(move || drop(c));
        let id = opened(&events); assert_eq!(msg(&events), HI);
        for _ in 0..30 { assert_eq!(msg(&events), ToEngine::SetConfig(Config::default())); }
        assert_eq!(msg(&events), ToEngine::Quit); closed(&events, id);
    }
    #[test] fn eight_places_and_no_strangers() {
        let (_s, events, name) = server("places");
        // The rules of DESIGN 13.4, read back from Windows.
        assert_eq!(rules_of(plain(&name).unwrap()), format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x12019b;;;{})S:(ML;;NW;;;ME)", sid()));
        while !matches!(next(&events).1, What::Closed) {}
        let mut all: Vec<_> = (0..8).map(|_| { let f = plain(&name).unwrap(); (opened(&events), f) }).collect();
        assert_eq!(plain(&name).unwrap_err().raw_os_error(), Some(ERROR_PIPE_BUSY.0 as i32));
        let (id, f) = all.remove(3); drop(f); closed(&events, id);
        let start = Instant::now(); let f = loop { match plain(&name) { Ok(f) => break f, Err(_) => assert!(start.elapsed() < SOON) } };
        all.push((opened(&events), f));
        // Nobody else can answer under our name, first or later.
        let wide_name = wide(&name);
        for first in [FILE_FLAGS_AND_ATTRIBUTES(0), FILE_FLAG_FIRST_PIPE_INSTANCE] {
            let h = unsafe { CreateNamedPipeW(PCWSTR(wide_name.as_ptr()), PIPE_ACCESS_DUPLEX | first, PIPE_TYPE_BYTE, PLACES, 0, 0, 0, None) };
            assert!(h.is_invalid()); assert_eq!(Error::from_thread(), ERROR_ACCESS_DENIED.into());
        }
        assert_eq!(instances(&name, &sid()).unwrap_err(), ERROR_ACCESS_DENIED.into());
        // Places are used again and again.
        for (id, f) in all { drop(f); closed(&events, id); }
        for _ in 0..40 { let (c, _r) = client(&name); let id = opened(&events); c.send(&ToEngine::GetState); let _ = msg(&events); drop(c); closed(&events, id); }
    }
    #[test] fn a_new_server_takes_over() {
        let (s, events, name) = server("again");
        let start = Instant::now(); assert!(Server::start_at::<ToEngine>(&name, &sid(), |_| {}).is_err()); assert!(start.elapsed() < Duration::from_secs(4));
        let f = plain(&name).unwrap(); let _ = opened(&events);
        drop(s); // `f` still holds its end, as the agent would after a crash of the engine
        let s = Server::start_at::<ToEngine>(&name, &sid(), |_| {}).unwrap();
        assert!(plain(&name).is_ok()); drop((s, f));
    }
    #[test] fn an_event_waits_for_its_ack() {
        let (_s, events, name) = server("ack"); let mut f = plain(&name).unwrap(); let _ = opened(&events);
        f.write_all(b"\"GetState\"\n\"Quit\"\n").unwrap();
        let first = events.recv_timeout(SOON).unwrap();
        assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
        drop(first); assert_eq!(msg(&events), ToEngine::Quit);
    }
    /// Eight clients write as fast as they can. Each has one event at a time in our hands, and everything arrives in order.
    #[test] fn a_flood() {
        const N: u32 = 1500;
        let (tx, events): (Sender<PipeEvent<u32>>, _) = channel(); let tx = Mutex::new(tx); let name = test_name("flood");
        let _s = Server::start_at(&name, &sid(), move |e| { let _ = tx.lock().unwrap().send(e); }).unwrap();
        for _ in 0..8 { let name = name.clone(); std::thread::spawn(move || { let mut f = plain(&name).unwrap(); let all: String = (0..N).map(|i| format!("{i}\n")).collect(); f.write_all(all.as_bytes()).unwrap(); }); }
        let mut seen: HashMap<ConnId, u32> = HashMap::new(); let (mut held, mut gone) = (Vec::new(), 0);
        while gone < 8 {
            held.push(events.recv_timeout(SOON).unwrap());
            held.extend(events.try_iter());
            assert!(held.len() <= 8);
            for e in held.drain(..) { match e.what { What::Open { .. } => { seen.insert(e.id, 0); } What::Msg(n) => { let s = seen.get_mut(&e.id).unwrap(); assert_eq!(n, *s); *s += 1; } What::Closed => { assert_eq!(seen[&e.id], N); gone += 1; } } }
        }
    }
}
