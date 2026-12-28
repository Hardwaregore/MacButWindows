//! Shows what can be learned about the Apple keyboard's battery right now, and whether its brightness keys can be read.
//! `cargo run -p mbw-win --example battery`                 reads once
//! `cargo run -p mbw-win --example battery watch [seconds]` runs both threads of the app for a while. Press the brightness keys, plug the keyboard in and out
//!
//! It only reads. The brightness is not changed, and nothing that identifies the keyboard is printed.
use mbw_core::proto::{Battery, ToEngine};
use mbw_win::battery::{self, Clock};
use mbw_win::consumer::{self, Consumer};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for line in battery::sources().into_iter().chain(consumer::declared()) { println!("{line}") }
    let t = Instant::now();
    let (with, without) = (battery::read(true), battery::read(false));
    println!("\nWith the log: {with:?}\nWithout it:   {without:?}\n(both in {:?})", t.elapsed());
    show(with);
    if args.first().map(String::as_str) != Some("watch") { return }
    let seconds = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60).clamp(1, 3600);
    println!("\nFor {seconds} seconds:");
    let start = Instant::now();
    let gauge = battery::start(false, move |m| {
        println!("{:>7} ms  {m:?}", start.elapsed().as_millis());
        if let ToEngine::Battery(b) = m { show(b) }
    });
    gauge.look(true);
    let Ok(keys) = Consumer::start(move |n| println!("{:>7} ms  brightness step {n}", start.elapsed().as_millis())) else { return };
    keys.set(true);
    std::thread::sleep(Duration::from_secs(seconds));
}

fn show(b: Option<Battery>) {
    let c = Clock::now();
    println!("  tooltip:  {:?}\n  menu:     {:?}\n  settings: {:?}", battery::tooltip(true, b, &c), battery::menu_line(b, &c), battery::settings_row(b, &c));
}
