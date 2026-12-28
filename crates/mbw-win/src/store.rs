//! The settings file.
use mbw_core::config::{Config, ConfigError, MAX_BYTES};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::time::Duration;

const FILE: &str = "config.toml";
const BAD: &str = "config.bad.toml";
/// Another program may hold the file for a moment: a virus scanner, a backup.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Loaded { Fresh, Ok, /** Kept as config.bad.toml, defaults used. */ Damaged(ConfigError), /** Written by a newer version, or could not be read. Defaults used, file left alone. Never call `save` afterwards. */ Newer }

/// Call inside `DesktopUser::as_user`. `dir` is our own folder: `roaming` plus `MacButWindows`.
pub fn load(dir: &Path) -> (Config, Loaded) {
    let file = dir.join(FILE);
    let bytes = match again(|| read(&file)) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return (Config::default(), Loaded::Fresh),
        Err(_) => return (Config::default(), Loaded::Newer),
    };
    match parse(&bytes) {
        Ok(c) => (c, Loaded::Ok),
        Err(ConfigError::NewerSchema(_)) => (Config::default(), Loaded::Newer),
        Err(e) => {
            let _ = again(|| fs::rename(&file, dir.join(BAD)));
            (Config::default(), Loaded::Damaged(e))
        }
    }
}
/// One byte more than allowed is enough to see that a file is too big.
fn read(file: &Path) -> std::io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(file)?.take(MAX_BYTES as u64 + 1).read_to_end(&mut b)?;
    Ok(b)
}
fn parse(bytes: &[u8]) -> Result<Config, ConfigError> {
    if bytes.len() > MAX_BYTES { return Err(ConfigError::TooBig) }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes); // some editors begin a file with this mark
    let line = |upto: usize| bytes[..upto].iter().filter(|b| **b == b'\n').count() as u32 + 1;
    Config::parse(str::from_utf8(bytes).map_err(|e| ConfigError::Damaged { line: line(e.valid_up_to()) })?)
}

/// Temporary file, flush, rename. Call inside `DesktopUser::as_user`, never on the hook or a window thread.
pub fn save(dir: &Path, c: &Config) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let new = dir.join("config.toml.tmp");
    let r = again(|| {
        let mut f = File::create(&new)?;
        f.write_all(c.to_toml().as_bytes())?;
        f.sync_all()
    }).and_then(|()| again(|| fs::rename(&new, dir.join(FILE))));
    if r.is_err() { let _ = fs::remove_file(&new); }
    r
}
fn again<T>(f: impl Fn() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 1..TRIES {
        match f() { Err(e) if e.kind() != ErrorKind::NotFound => std::thread::sleep(PAUSE), r => return r }
    }
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mbw_core::config::OptionChars;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    struct Temp(PathBuf);
    impl Temp { fn new(name: &str) -> Temp { let d = std::env::temp_dir().join(format!("mbw-store-{name}-{}", std::process::id())); let _ = fs::remove_dir_all(&d); Temp(d) } }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    fn with(name: &str, bytes: &[u8]) -> (Temp, (Config, Loaded)) { let t = Temp::new(name); fs::create_dir_all(&t.0).unwrap(); fs::write(t.0.join(FILE), bytes).unwrap(); let r = load(&t.0); (t, r) }
    fn other() -> Config { Config { option_chars: OptionChars::Left, quick_look: false, welcomed: true, ..Default::default() } }

    #[test] fn first_start_then_saved() {
        let t = Temp::new("fresh");
        assert_eq!(load(&t.0), (Config::default(), Loaded::Fresh));
        save(&t.0, &other()).unwrap(); // makes the folder
        assert_eq!(load(&t.0), (other(), Loaded::Ok));
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }
    #[test] fn damaged_files_are_kept_aside() {
        let big = "#".repeat(MAX_BYTES + 1);
        for (name, bytes, error) in [("toml", &b"quick_look = false\ntop_row = = x"[..], ConfigError::Damaged { line: 2 }), ("bytes", b"\n\n\xff\xfe", ConfigError::Damaged { line: 3 }), ("big", big.as_bytes(), ConfigError::TooBig)] {
            let (t, r) = with(name, bytes);
            assert_eq!(r, (Config::default(), Loaded::Damaged(error)));
            assert_eq!(fs::read(t.0.join(BAD)).unwrap(), bytes);
            assert_eq!(load(&t.0), (Config::default(), Loaded::Fresh));
            save(&t.0, &other()).unwrap(); assert_eq!(load(&t.0), (other(), Loaded::Ok));
        }
    }
    #[test] fn a_newer_file_is_left_alone() {
        let text = b"schema = 2\nquick_look = false\nnew_thing = 5";
        let (t, r) = with("newer", text);
        assert_eq!(r, (Config::default(), Loaded::Newer)); assert_eq!(fs::read(t.0.join(FILE)).unwrap(), text); assert!(!t.0.join(BAD).exists());
    }
    #[test] fn a_file_that_cannot_be_read_is_left_alone() {
        let t = Temp::new("unreadable"); fs::create_dir_all(t.0.join(FILE)).unwrap(); // a folder of that name
        assert_eq!(load(&t.0), (Config::default(), Loaded::Newer));
        assert!(save(&t.0, &other()).is_err()); assert!(!t.0.join("config.toml.tmp").exists());
    }
    #[test] fn a_mark_at_the_beginning_is_no_damage() { let (_t, r) = with("mark", b"\xef\xbb\xbfquick_look = false"); assert_eq!(r, (Config { quick_look: false, ..Default::default() }, Loaded::Ok)); }
    #[test] fn a_file_in_use_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let (t, _) = with("busy", b"quick_look = false");
        let held = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(t.0.join(FILE)).unwrap();
        let h = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(150)); drop(held) });
        assert_eq!(load(&t.0).1, Loaded::Ok); h.join().unwrap();
    }
    /// A reader never sees half a file, however often we save.
    #[test] fn no_torn_reads() {
        let (t, done) = (Temp::new("torn"), AtomicBool::new(false));
        save(&t.0, &other()).unwrap();
        let read = std::thread::scope(|s| {
            let reader = s.spawn(|| { let mut n = 0; while !done.load(Relaxed) { if let Ok(b) = fs::read(t.0.join(FILE)) { let c = parse(&b).unwrap(); assert!(!b.is_empty() && (c == other() || c == Config::default())); n += 1 } } n });
            for i in 0..300 { save(&t.0, &if i % 2 == 0 { Config::default() } else { other() }).unwrap(); }
            done.store(true, Relaxed); reader.join().unwrap()
        });
        assert!(read > 20, "{read}"); assert_eq!(load(&t.0), (other(), Loaded::Ok));
    }
}
