//! File names for screenshots.
#[derive(Clone, Copy, Debug)]
pub struct LocalTime { pub year: u16, pub month: u8, pub day: u8, pub hour: u8, pub minute: u8, pub second: u8 }

/// `Screenshot 2026-12-27 at 1.05.33 PM.png`. An ordinary space before AM/PM, not the narrow one macOS uses: that breaks some programs.
/// `n` is 1 for the first try, then 2, 3 for more displays or names that are taken.
pub fn screenshot(t: LocalTime, clock_24h: bool, n: u32) -> String {
    let time = if clock_24h { format!("{}.{:02}.{:02}", t.hour, t.minute, t.second) } else { format!("{}.{:02}.{:02} {}", (t.hour + 11) % 12 + 1, t.minute, t.second, if t.hour < 12 { "AM" } else { "PM" }) };
    let more = if n > 1 { format!(" ({n})") } else { String::new() };
    format!("Screenshot {}-{:02}-{:02} at {time}{more}.png", t.year, t.month, t.day)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn names() {
        let t = LocalTime { year: 2026, month: 12, day: 7, hour: 13, minute: 5, second: 3 };
        assert_eq!(screenshot(t, false, 1), "Screenshot 2026-12-07 at 1.05.03 PM.png"); assert_eq!(screenshot(t, true, 2), "Screenshot 2026-12-07 at 13.05.03 (2).png");
        assert_eq!(screenshot(LocalTime { hour: 0, ..t }, false, 1), "Screenshot 2026-12-07 at 12.05.03 AM.png");
    }
}
