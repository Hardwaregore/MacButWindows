//! The files that see keys must not be able to write them anywhere.
use std::path::Path;
fn read(f: &str) -> String { std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(f)).unwrap() }

#[test] fn files_that_see_keys_do_not_log() {
    for f in ["src/hook.rs", "src/inject.rs", "src/focus.rs", "src/consumer.rs", "src/hid.rs"] {
        let s = read(f);
        for bad in ["note(", "log::", "print!", "println!", "dbg!", "OutputDebugString", "std::fs", "io::Write", "File::"] { assert!(!s.contains(bad), "{f} contains {bad}"); }
    }
}
/// The live test prints, but it is told nothing except that the on/off shortcut was used.
#[test] fn the_live_test_prints_no_keys() {
    let s = read("examples/live.rs");
    for bad in ["{:?}", ":?}", "KeyEvent", "Verdict", "GetAsyncKeyState", "vkCode", "events"] { assert!(!s.contains(bad), "live.rs contains {bad}"); }
    assert_eq!(s.matches("Cmd::").count(), 1); assert!(s.contains("if c == Cmd::Toggle { mail.post(Msg::Toggled); }"));
}
