//! Keys and chords. Nothing here may print a key: a leaked log line must not reveal typing.
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Vk(pub u8);
impl fmt::Debug for Vk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("Vk(..)") }
}
impl Vk {
    /// Must be sent with `KEYEVENTF_EXTENDEDKEY`. Without it these are the number pad's versions of the keys (or the left-hand modifier).
    /// Do not ask `MapVirtualKeyExW`: it reports arrows, Home, End, Insert and Delete without the E0 prefix.
    pub const fn is_extended(self) -> bool { matches!(self.0, 0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5..=0xB7) }
}

pub mod vk {
    use super::Vk;
    pub const BACK: Vk = Vk(0x08); pub const TAB: Vk = Vk(0x09); pub const CLEAR: Vk = Vk(0x0C); pub const RETURN: Vk = Vk(0x0D);
    pub const ESC: Vk = Vk(0x1B); pub const SPACE: Vk = Vk(0x20); pub const PGUP: Vk = Vk(0x21); pub const PGDN: Vk = Vk(0x22);
    pub const END: Vk = Vk(0x23); pub const HOME: Vk = Vk(0x24); pub const LEFT: Vk = Vk(0x25); pub const UP: Vk = Vk(0x26);
    pub const RIGHT: Vk = Vk(0x27); pub const DOWN: Vk = Vk(0x28); pub const INSERT: Vk = Vk(0x2D); pub const DELETE: Vk = Vk(0x2E);
    pub const LWIN: Vk = Vk(0x5B); pub const RWIN: Vk = Vk(0x5C);
    /// Clear on an Apple keyboard. With Control held, Windows calls the same key Pause.
    pub const NUM_LOCK: Vk = Vk(0x90); pub const PAUSE: Vk = Vk(0x13);
    pub const NUM_ADD: Vk = Vk(0x6B); pub const NUM_SUB: Vk = Vk(0x6D);
    pub const F1: Vk = Vk(0x70); pub const F2: Vk = Vk(0x71); pub const F3: Vk = Vk(0x72); pub const F4: Vk = Vk(0x73);
    pub const F7: Vk = Vk(0x76); pub const F8: Vk = Vk(0x77); pub const F9: Vk = Vk(0x78); pub const F10: Vk = Vk(0x79);
    pub const F11: Vk = Vk(0x7A); pub const F12: Vk = Vk(0x7B); pub const F13: Vk = Vk(0x7C); pub const F24: Vk = Vk(0x87);
    pub const LSHIFT: Vk = Vk(0xA0); pub const RSHIFT: Vk = Vk(0xA1); pub const LCTRL: Vk = Vk(0xA2); pub const RCTRL: Vk = Vk(0xA3);
    pub const LALT: Vk = Vk(0xA4); pub const RALT: Vk = Vk(0xA5);
    pub const VOL_MUTE: Vk = Vk(0xAD); pub const VOL_DOWN: Vk = Vk(0xAE); pub const VOL_UP: Vk = Vk(0xAF);
    pub const NEXT_TRACK: Vk = Vk(0xB0); pub const PREV_TRACK: Vk = Vk(0xB1); pub const PLAY_PAUSE: Vk = Vk(0xB3);
    pub const SEMICOLON: Vk = Vk(0xBA); pub const PLUS: Vk = Vk(0xBB); pub const COMMA: Vk = Vk(0xBC); pub const MINUS: Vk = Vk(0xBD);
    pub const PERIOD: Vk = Vk(0xBE); pub const SLASH: Vk = Vk(0xBF); pub const GRAVE: Vk = Vk(0xC0);
    pub const LBRACKET: Vk = Vk(0xDB); pub const BACKSLASH: Vk = Vk(0xDC); pub const RBRACKET: Vk = Vk(0xDD); pub const QUOTE: Vk = Vk(0xDE);
    /// Unassigned key used to stop a lone Alt or Win from opening a menu.
    pub const MASK: Vk = Vk(0xE8);
}

/// One physical key event, exactly as the hook saw it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyEvent { pub vk: Vk, pub scan: u8, pub extended: bool, pub down: bool, pub time_ms: u32, /** When the hook got it, from `QueryPerformanceCounter`. Only differences mean anything. */ pub at_us: u64 }

/// The user's modifiers, in Mac terms.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, Serialize, Deserialize)]
pub struct Mods(pub u8);
impl Mods {
    pub const NONE: Mods = Mods(0); pub const CMD: Mods = Mods(1); pub const CTRL: Mods = Mods(2);
    pub const OPT: Mods = Mods(4); pub const SHIFT: Mods = Mods(8);
    pub const fn or(self, o: Mods) -> Mods { Mods(self.0 | o.0) }
    pub const fn without(self, o: Mods) -> Mods { Mods(self.0 & !o.0) }
    pub const fn has(self, o: Mods) -> bool { self.0 & o.0 == o.0 && o.0 != 0 }
    pub const fn is_empty(self) -> bool { self.0 == 0 }
}

/// A shortcut such as `ctrl+option+cmd+esc`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord { pub mods: Mods, pub key: Vk }

const NAMES: &[(&str, u8)] = &[("esc", 0x1B), ("space", 0x20), ("tab", 0x09), ("return", 0x0D), ("backspace", 0x08), ("delete", 0x2E), ("left", 0x25), ("up", 0x26),
    ("right", 0x27), ("down", 0x28), ("home", 0x24), ("end", 0x23), ("pageup", 0x21), ("pagedown", 0x22), (";", 0xBA), ("=", 0xBB), ("comma", 0xBC), ("-", 0xBD), (".", 0xBE), ("/", 0xBF), ("`", 0xC0), ("[", 0xDB), ("\\", 0xDC), ("]", 0xDD), ("'", 0xDE)];

impl Chord {
    /// While the app is off this key belongs to us in every program, so it must not be an everyday shortcut:
    /// two of cmd, ctrl and option, or F13-F24. Keys without a name in the settings file are refused.
    pub fn is_safe(&self) -> bool {
        let strong = [Mods::CMD, Mods::CTRL, Mods::OPT].iter().filter(|m| self.mods.has(**m)).count();
        self.key_name().is_some() && (strong >= 2 || (vk::F13.0..=vk::F24.0).contains(&self.key.0))
    }
    fn key_name(&self) -> Option<String> {
        Some(match self.key.0 {
            k @ (0x30..=0x39 | 0x41..=0x5A) => (k as char).to_ascii_lowercase().to_string(),
            k @ 0x70..=0x87 => format!("f{}", k - 0x6F),
            k => NAMES.iter().find(|n| n.1 == k)?.0.to_string(),
        })
    }
}
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, n) in [(Mods::CTRL, "ctrl"), (Mods::OPT, "option"), (Mods::SHIFT, "shift"), (Mods::CMD, "cmd")] { if self.mods.has(m) { write!(f, "{n}+")?; } }
        f.write_str(self.key_name().as_deref().unwrap_or("unknown"))
    }
}
impl std::str::FromStr for Chord {
    type Err = ();
    fn from_str(s: &str) -> Result<Chord, ()> {
        let (mut mods, mut key) = (Mods::NONE, None);
        for p in s.split('+').map(str::trim) {
            let m = match p { "ctrl" => Mods::CTRL, "option" => Mods::OPT, "shift" => Mods::SHIFT, "cmd" => Mods::CMD, _ => Mods::NONE };
            if !m.is_empty() { if key.is_some() || mods.has(m) { return Err(()) } mods = mods.or(m); continue; }
            if key.is_some() { return Err(()) }
            let b = p.as_bytes();
            key = Some(Vk(match b {
                [c @ (b'0'..=b'9' | b'a'..=b'z')] => c.to_ascii_uppercase(),
                [b'f', n @ ..] if !n.is_empty() => match p[1..].parse::<u8>() { Ok(n @ 1..=24) => 0x6F + n, _ => return Err(()) },
                _ => NAMES.iter().find(|n| n.0 == p).ok_or(())?.1,
            }));
        }
        Ok(Chord { mods, key: key.ok_or(())? })
    }
}
impl Serialize for Chord { fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.collect_str(self) } }
impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Chord, D::Error> {
        let s = std::borrow::Cow::<str>::deserialize(d)?;
        s.parse().map_err(|_| serde::de::Error::custom("not a shortcut"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn round_trip() { for s in ["ctrl+option+cmd+esc", "f19", "shift+cmd+4", "option+`", "cmd+comma", "ctrl+f1"] { assert_eq!(s.parse::<Chord>().unwrap().to_string(), s); } }
    #[test] fn rejects() { for s in ["", "cmd", "cmd+a+b", "cmd+cmd+a", "f25", "cmd+nope"] { assert!(s.parse::<Chord>().is_err(), "{s}"); } }
    #[test] fn a_safe_shortcut_survives_the_settings_file() {
        for k in 0..=255u8 { for m in 0..16u8 { let c = Chord { mods: Mods(m), key: Vk(k) }; if c.is_safe() { assert_eq!(c.to_string().parse(), Ok(c)); } } }
        for s in ["ctrl+c", "cmd+v", "option+a", "shift+cmd+l", "f12"] { assert!(!s.parse::<Chord>().unwrap().is_safe(), "{s}"); }
        for s in ["ctrl+option+cmd+esc", "ctrl+option+t", "f19"] { assert!(s.parse::<Chord>().unwrap().is_safe(), "{s}"); }
    }
    #[test] fn extended_keys() {
        for k in [vk::LEFT, vk::RIGHT, vk::UP, vk::DOWN, vk::HOME, vk::END, vk::PGUP, vk::PGDN, vk::INSERT, vk::DELETE, vk::LWIN, vk::RWIN, vk::RCTRL, vk::RALT, vk::VOL_MUTE, vk::PLAY_PAUSE, vk::NUM_LOCK] { assert!(k.is_extended()); }
        for k in [vk::RETURN, vk::BACK, vk::TAB, vk::LCTRL, vk::LALT, vk::LSHIFT, vk::RSHIFT, vk::MASK, vk::F1, Vk(b'C'), Vk(0x61), vk::CLEAR, vk::PAUSE] { assert!(!k.is_extended()); }
    }
    #[test] fn debug_hides_keys() { assert!(!format!("{:?}", KeyEvent { vk: Vk(b'P'), scan: 0, extended: false, down: true, time_ms: 0, at_us: 0 }).contains("80")); }
}
