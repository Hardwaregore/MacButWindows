// Reads class names and the program name of the foreground window. Prints timings only.
use mbw_core::context::Env; use mbw_win::focus::Probe; use std::time::Instant;
fn stats(n: &str, mut f: impl FnMut()) { let mut v: Vec<u128> = (0..20000).map(|_| { let t = Instant::now(); f(); t.elapsed().as_nanos() }).collect(); v.sort(); println!("{n}: median {:.1} us, p99 {:.1} us, worst {:.0} us", v[10000] as f64 / 1e3, v[19800] as f64 / 1e3, v[19999] as f64 / 1e3); }
fn main() {
    stats("place + focus id", || { let mut p = Probe::default(); p.place(); p.focus_id(); });
    stats("app kind, not cached (opens the process)", || { Probe::default().app(); });
    let mut p = Probe::default(); p.app(); stats("app kind, cached", || { p.new_event(); p.app(); });
    stats("7 x GetAsyncKeyState", || { for k in 0xA0..0xA7 { p.sys_down(mbw_core::key::Vk(k)); } });
    p.new_event(); println!("now: {:?} {:?}", p.app(), p.place());
}
