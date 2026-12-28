//! A log line is a fixed text from our source code plus one number: no titles, no paths. The number could be a key code,
//! so the files that see keys may not log at all (`tests/no_key_log.rs`).
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

/// Lines that may wait for the disk, or for `start`.
const WAITING: usize = 200;
const MAX_BYTES: u64 = 1024 * 1024;

enum Item { Line { at: SYSTEMTIME, event: &'static str, n: i64 }, /** Dropped when everything before it is on the disk. */ Flush(#[allow(dead_code)] SyncSender<()>) }
struct Log { tx: SyncSender<Item>, rx: Mutex<Option<Receiver<Item>>>, lost: AtomicU32 }
static LOG: LazyLock<Log> = LazyLock::new(Log::new);

/// Never blocks. Lines from before `start` are kept (up to 200).
pub fn note(event: &'static str, n: i64) { LOG.note(event, n) }
/// `role` picks the file name: engine.log, agent.log, ui.log, guard.log. 1 MB, two old files.
pub fn start(role: &'static str, user: crate::launch::DesktopUser) {
    let Some(rx) = LOG.take() else { return };
    // Should Windows not let us act as the user, nothing is written at all, and never with our own rights.
    let _ = std::thread::Builder::new().name("log".into()).spawn(move || user.as_user(|| {
        LOG.write(&rx, &user.local.join("MacButWindows").join("logs"), role, MAX_BYTES)
    }));
}
/// Waits until the lines noted so far are in the file, half a second at most. Call it before the process ends.
pub fn flush() { LOG.flush() }

impl Log {
    fn new() -> Log { let (tx, rx) = sync_channel(WAITING); Log { tx, rx: Mutex::new(Some(rx)), lost: AtomicU32::new(0) } }
    fn take(&self) -> Option<Receiver<Item>> { self.rx.lock().unwrap_or_else(PoisonError::into_inner).take() }
    fn note(&self, event: &'static str, n: i64) {
        if self.tx.try_send(Item::Line { at: unsafe { GetLocalTime() }, event, n }).is_err() { self.lost.fetch_add(1, Relaxed); }
    }
    fn flush(&self) {
        if self.rx.lock().unwrap_or_else(PoisonError::into_inner).is_some() { return } // nobody writes yet
        let end = Instant::now() + Duration::from_millis(500);
        let (tx, written) = sync_channel(0);
        let mut item = Item::Flush(tx);
        while let Err(TrySendError::Full(back)) = self.tx.try_send(item) {
            if Instant::now() >= end { return }
            std::thread::sleep(Duration::from_millis(5));
            item = back;
        }
        let _ = written.recv_timeout(end.saturating_duration_since(Instant::now()));
    }
    fn write(&self, rx: &Receiver<Item>, dir: &Path, role: &str, max: u64) {
        while let Ok(first) = rx.recv() {
            let (mut text, mut waiting) = (String::new(), Vec::new());
            for item in std::iter::once(first).chain(rx.try_iter().take(WAITING)) {
                match item { Item::Line { at, event, n } => text += &line(at, event, n), Item::Flush(tx) => waiting.push(tx) }
            }
            let lost = self.lost.swap(0, Relaxed);
            if lost > 0 { text += &line(unsafe { GetLocalTime() }, "log: lines lost", lost as i64) }
            let _ = append(dir, role, &text, max); // a full disk must not stop anything else
        }
    }
}
fn line(t: SYSTEMTIME, event: &str, n: i64) -> String {
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}  {event}  {n}\r\n", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}
/// Opens the file anew each time: Settings and Force Quit share ui.log, and either may move it aside.
fn append(dir: &Path, role: &str, text: &str, max: u64) -> std::io::Result<()> {
    let name = |old: &str| -> PathBuf { dir.join(format!("{role}{old}.log")) };
    fs::create_dir_all(dir)?;
    if fs::metadata(name("")).is_ok_and(|m| m.len() + text.len() as u64 > max) {
        let _ = fs::rename(name(".1"), name(".2"));
        let _ = fs::rename(name(""), name(".1"));
    }
    fs::OpenOptions::new().append(true).create(true).open(name(""))?.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp(name: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("mbw-log-{name}-{}", std::process::id())); let _ = fs::remove_dir_all(&d); d }
    fn text(d: &Path, f: &str) -> String { fs::read_to_string(d.join(f)).unwrap() }

    #[test] fn early_lines_are_kept_and_nothing_blocks() {
        let d = temp("early"); let l: &'static Log = Box::leak(Box::new(Log::new()));
        let start = Instant::now(); for i in 0..5000 { l.note("before", i) } l.flush(); assert!(start.elapsed() < Duration::from_secs(2));
        let rx = l.take().unwrap(); assert!(l.take().is_none());
        { let d = d.clone(); std::thread::spawn(move || l.write(&rx, &d, "engine", MAX_BYTES)); }
        l.flush(); l.note("after", -7); l.flush();
        let t = text(&d, "engine.log"); let lines: Vec<_> = t.lines().collect();
        assert_eq!(lines.len(), 200 + 1 + 1);
        for (i, l) in lines[..200].iter().enumerate() { assert!(l.ends_with(&format!("  before  {i}")), "{l}"); }
        assert!(lines[200].ends_with("  log: lines lost  4800")); assert!(lines[201].ends_with("  after  -7"));
        assert!(lines[0].starts_with("20") && lines[0].as_bytes()[10] == b' ');
        fs::remove_dir_all(d).unwrap();
    }
    #[test] fn one_file_and_two_old_ones() {
        let d = temp("rotate"); let line = format!("{}\n", "x".repeat(99));
        for i in 0..100 { append(&d, "agent", &format!("{i:03}{}", &line[3..]), 1000).unwrap(); }
        let mut names: Vec<_> = fs::read_dir(&d).unwrap().map(|e| e.unwrap()).inspect(|e| assert!(e.metadata().unwrap().len() <= 1000)).map(|e| e.file_name().into_string().unwrap()).collect(); names.sort();
        assert_eq!(names, ["agent.1.log", "agent.2.log", "agent.log"]);
        assert!(text(&d, "agent.log").starts_with("090") && text(&d, "agent.1.log").starts_with("080") && text(&d, "agent.2.log").starts_with("070"));
        fs::remove_dir_all(d).unwrap();
    }
    #[test] fn a_disk_that_refuses_changes_nothing() {
        let d = temp("refuse"); fs::write(&d, "a file where the folder should be").unwrap();
        let l: &'static Log = Box::leak(Box::new(Log::new())); let rx = l.take().unwrap();
        { let d = d.clone(); std::thread::spawn(move || l.write(&rx, &d, "engine", MAX_BYTES)); }
        l.note("a", 1); l.flush(); fs::remove_file(&d).unwrap(); l.note("b", 2); l.flush();
        assert!(text(&d, "engine.log").ends_with("  b  2\r\n")); fs::remove_dir_all(d).unwrap();
    }
}
